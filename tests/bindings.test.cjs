const {test}=require('node:test');
const assert=require('node:assert/strict');
const vm=require('node:vm');
const fs=require('node:fs');
const source=fs.readFileSync(require('node:path').join(__dirname,'../agents/verify-bindings.js'),'utf8');
function fixture(){
 const memory=Buffer.alloc(512,0x90),base=0x140000000;
 memory.writeBigUInt64LE(BigInt(base+300),64+8);
 const pointer=n=>({add:v=>pointer(n+v),equals:p=>n===p.value,compare:p=>Math.sign(n-p.value),value:n,
  readByteArray:len=>Uint8Array.from(memory.subarray(n-base,n-base+len)).buffer,
  readPointer:()=>pointer(Number(memory.readBigUInt64LE(n-base)))});
 const pattern=Array.from(memory.subarray(64,128));pattern.fill(0,8,16);
 const context={VOJO_MODULE_PATH:'C:\\Studio\\VortexStudio.exe',VOJO_BINDINGS:{entry:{rva:64,pattern,relocations:[{offset:8,target_rva:300}],executable:true}},
  Process:{mainModule:{base:pointer(base),path:'\\\\?\\C:\\Studio\\VortexStudio.exe',size:512},findRangeByAddress:()=>({base:pointer(base),size:512,protection:'r-x'})}};
 return {context,memory,run:()=>vm.runInNewContext(source,context)};
}
test('loaded module path, rebased pointer and bytes match before use',()=>{
 const f=fixture();f.run();assert.equal(f.context.nativeAddress('entry').value,0x140000040);
 assert.throws(()=>f.context.nativeAddress('missing'),/Missing verified/);
});
test('rejects wrong module, modified signatures, relocations, protections and bounds',()=>{
 for(const change of [
  f=>f.context.Process.mainModule.path='C:\\Other\\VortexStudio.exe',
  f=>f.memory[64]^=1,
  f=>f.memory[72]^=1,
  f=>f.context.Process.findRangeByAddress=()=>({protection:'rw-'}),
  f=>f.context.Process.findRangeByAddress=()=>null,
  f=>f.context.Process.mainModule.size=100
 ]){const f=fixture();change(f);assert.throws(f.run);}
});
test('checks complete dependency bodies while reusing a mapped memory range',()=>{
 const f=fixture();let queries=0;
 const lookup=f.context.Process.findRangeByAddress;
 f.context.Process.findRangeByAddress=address=>{queries++;return lookup(address);};
 f.context.VOJO_BINDINGS.dependency={rva:128,pattern:Array.from(f.memory.subarray(128,384)),relocations:[],executable:true};
 f.run();assert.equal(queries,1);
 const changed=fixture();changed.context.VOJO_BINDINGS.dependency=f.context.VOJO_BINDINGS.dependency;
 changed.memory[300]^=1;
 assert.throws(changed.run,/Loaded signature changed: dependency/);
});

const macProfile=require('../compatibility/vortex-0.11.1-macos-arm64.json');
function macFixture(){
 const f=fixture(),c=f.context,mod=c.Process.mainModule;
 c.VOJO_PROFILE={abi:macProfile.abi};
 c.VOJO_LOCATORS={text_end:256,const_end:480,image_end:512};
 c.VOJO_MODULE_PATH=mod.path='/Applications/Vortex Studio.app/Contents/MacOS/VortexStudio';
 c.Process.platform='darwin';c.Process.arch='arm64';mod.size=256;
 c.Process.findRangeByAddress=p=>{
  const code=p.value<mod.base.value+256;
  return {base:mod.base.add(code?0:256),size:256,protection:code?'r-x':'r--',file:{path:mod.path}};
 };
 c.VOJO_BINDINGS.empty_collapsed_set={rva:300,pattern:Array(32).fill(0x90),relocations:[],executable:false};
 return f;
}
test('Apple Silicon validates __DATA_CONST beyond the reported __TEXT size',()=>{
 const f=macFixture();f.run();
 assert.equal(f.context.nativeAddress('empty_collapsed_set').value,0x140000000+300);
 for(const change of [
  c=>c.Process.arch='x64',
  c=>c.Process.mainModule.path=c.VOJO_MODULE_PATH.toLowerCase(),
  c=>c.VOJO_BINDINGS.entry.relocations[0].target_rva=512,
  c=>c.VOJO_BINDINGS.empty_collapsed_set.executable=true,
  c=>c.VOJO_LOCATORS.const_end=310,
  c=>c.Process.findRangeByAddress=()=>({base:c.Process.mainModule.base,size:512,protection:'rwx'}),
  c=>c.Process.findRangeByAddress=()=>({base:c.Process.mainModule.base,size:512,protection:'r-x',file:{path:'/other'}})
 ]){const bad=macFixture();change(bad.context);assert.throws(bad.run);}
});
test('arm64 aggregate returns preserve arguments, result width and allocator order',()=>{
 const f=macFixture();f.run();
 const calls=[],exports=[],out=[];
 const js=fs.readFileSync(require('node:path').join(__dirname,'../agents/agent.js'),'utf8');
 Object.assign(f.context,{
  Module:{getGlobalExportByName(name){exports.push(name);return name;}},
  uint64:Number,nativeAddress:n=>n,
  NativeFunction:function(name,ret,args){return(...values)=>{calls.push([name,values]);if(Array.isArray(ret))return ret.map((_,i)=>i+1);};},
  out:{add:i=>({writeU64:n=>out.push([i,n])})}
 });
 vm.runInNewContext(js.slice(0,js.indexOf('const borrowed'))+
  'readNative(out,11,12);allocateNative(0,8,80);freeBuffer(31);',f.context);
 assert.deepEqual(calls,[['read_source',[11,12]],['allocate',[80,8]],['free',[31]]]);
 assert.deepEqual(exports,['free']);
 assert.deepEqual(out,Array.from({length:7},(_,i)=>[i*8,i+1]));
});
