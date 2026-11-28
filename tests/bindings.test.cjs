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
