'use strict';
// Native ABI is authorized by the embedded compatibility contract before loading.
// On AArch64 Darwin the indirect result address is passed in x8. Let
// libffi marshal the aggregate so x0 remains the first ordinary argument.
function resultFunction(name,words,args){
 if(!macArm)return new NativeFunction(nativeAddress(name),'pointer',['pointer',...args]);
 const call=new NativeFunction(nativeAddress(name),Array(words).fill('uint64'),args);
 return (out,...values)=>{
  const result=call(...values);
  if(result.length!==words)throw new Error('Invalid native result size for '+name);
  for(let i=0;i<words;i++)out.add(i*8).writeU64(result[i]);
  return out;
 };
}
const readNative=resultFunction('read_source',7,['pointer','pointer']);
const writeNative=new NativeFunction(nativeAddress('write_source'),macArm?'uint8':'bool',['pointer','pointer','uint64','pointer','uint64']);
const dropString=new NativeFunction(nativeAddress('drop_string'),'void',['pointer']);
const treeNative=resultFunction('read_tree',7,['pointer','pointer']);
const dropResult=new NativeFunction(nativeAddress('drop_result'),'void',['pointer']);
const createNative=resultFunction('create_instance',7,['pointer','pointer']);
const alloc=new NativeFunction(nativeAddress('allocate'),'pointer',macArm?['uint64','uint64']:['pointer','uint32','uint64']);
const allocateNative=macArm?((_,alignment,size)=>alloc(size,uint64(alignment))):alloc;
const release=macArm?new NativeFunction(Module.getGlobalExportByName('free'),'void',['pointer']):new NativeFunction(Module.getGlobalExportByName('HeapFree'),'bool',['pointer','uint32','pointer']);
const getHeap=macArm?null:new NativeFunction(Module.getGlobalExportByName('GetProcessHeap'),'pointer',[]);
function freeBuffer(buffer){if(macArm)release(buffer);else release(getHeap(),0,buffer);}
const borrowed=new Set();
const services=['ReplicatedStorage','StarterPlayerScripts','StarterCharacterScripts','ServerScriptService'];
const scriptClasses=['Script','LocalScript','ModuleScript'];
const queue=[];
let frame=0, context=null;
function contextKey(handle) {return handle.readPointer().toString();}
function markDirty(dirty){dirty.add(24).writeU8(1);dirty.add(8).writeU64(dirty.add(8).readU64().add(1));}
function createNode(handle,parent,className,name,probeGuard=null){
 const keep=[],allocations=[];borrowed.add(keep);let consumed=false;
 const own=(text,at)=>{
  const length=unescape(encodeURIComponent(text)).length,capacity=Math.max(1,length);
  const buffer=allocateNative(ptr(0),8,uint64(capacity));
  if(buffer.isNull())throw new Error('Native allocation failed');
  allocations.push(buffer);const input=Memory.allocUtf8String(text);keep.push(input);
  if(length)Memory.copy(buffer,input,length);
  at.writeU64(capacity);at.add(8).writePointer(buffer);at.add(16).writeU64(length);
 };
 try{
  const vector=allocateNative(ptr(0),8,uint64(80));
  if(vector.isNull())throw new Error('Native allocation failed');
  allocations.push(vector);own('Name',vector);vector.add(32).writeU8(2);own(name,vector.add(40));
  const closure=Memory.alloc(40),parentId=Memory.alloc(8),klass=Memory.alloc(24),out=probeGuard?probeGuard.pointer:Memory.alloc(56),classBuffer=Memory.allocUtf8String(className);
  keep.push(closure,parentId,klass,out,classBuffer);
  parentId.writeU64(uint64(parent));klass.writeU64(0);klass.add(8).writePointer(classBuffer);klass.add(16).writeU64(className.length);
  closure.writeU64(1);closure.add(8).writePointer(vector);closure.add(16).writeU64(1);closure.add(24).writePointer(parentId);closure.add(32).writePointer(klass);
  consumed=true;createNative(out,handle.readPointer(),closure);
  if(probeGuard)probeGuard.check();
  const tag=out.readS64().toString();
  if(tag!=='-1'){dropResult(out);throw new Error('Studio creation failed (native variant '+tag+')');}
  return out.add(8).readU64().toString();
 }finally{
  if(!consumed){allocations.forEach(freeBuffer);}
  if(probeGuard)probeGuard.check();
  borrowed.delete(keep);
 }
}
function readTree(handle,all=false) {
 const out=Memory.alloc(56),collapsed=Memory.alloc(32),flag=Memory.alloc(1),closure=Memory.alloc(24);
 // Private empty collapsed set: enumerate descendants without changing Explorer.
 Memory.copy(collapsed,nativeAddress('empty_collapsed_set'),32);flag.writeU8(0);
 closure.writePointer(collapsed);closure.add(8).writePointer(flag);closure.add(16).writePointer(ptr(0));
 treeNative(out,macArm?handle.readPointer():handle,closure);
 const tag=out.readS64().toString();
 if(tag==='-2')throw new Error('No editable Studio project is loaded');
 if(tag!=='-1'){dropResult(out);throw new Error('Studio hierarchy read failed');}
 const rows=out.add(16).readPointer(),count=out.add(24).readU64().toNumber();
 try {
  if(count>100000)throw new Error('Studio hierarchy exceeds 100000 rows');
  const stack=[],ids=[],scripts=[];
  for(let i=0;i<count;i++){
   const row=rows.add(i*56),n=row.add(16).readU64().toNumber(),c=row.add(40).readU64().toNumber(),depth=row.add(48).readU32();
   if(n>4096||c>256||depth>256||depth>stack.length)throw new Error('Unsupported Studio hierarchy row');
   const name=n?row.add(8).readPointer().readUtf8String(n):'';
   const className=c?row.add(32).readPointer().readUtf8String(c):'';
   const id=row.add(24).readU64().toString(),parentId=depth?ids[depth-1]:null;
   stack.length=depth;stack.push(depth===0?className:name);ids.length=depth;ids.push(id);
   if(all||['Script','LocalScript','ModuleScript'].includes(className)){
    const entry={id,name,class_name:className,path:stack.join('/')};
    if(all)entry.parent_id=parentId;
    scripts.push(entry);
   }
  }
  return scripts;
 }finally{
  for(let i=0;i<count;i++)dropString(rows.add(i*56));
  dropString(out.add(8));
 }
}
function readSource(handle,id) {
 const out=Memory.alloc(56),key=Memory.alloc(8);key.writeU64(uint64(id));
 readNative(out,macArm?handle.readPointer():handle,key);
 const tag=out.readS64().toString();
 if(tag!=='-1') {if(tag!=='-2')dropResult(out);throw new Error('Script source unavailable');}
 if(out.add(8).readS64().toString()==='-1')throw new Error('Script source unavailable');
 try {
  const length=out.add(24).readU64().toNumber();
  if(length>1048576)throw new Error('Source exceeds 1 MiB limit');
  return length?out.add(16).readPointer().readUtf8String(length):'';
 }finally{dropString(out.add(8));}
}
function enqueue(fn) {
 if(queue.length>=32)throw new Error('Bridge queue full');
 return new Promise((resolve,reject)=>{
  const job={fn,resolve,reject};queue.push(job);
  job.timer=setTimeout(()=>{const i=queue.indexOf(job);if(i>=0){queue.splice(i,1);reject(new Error('Studio editor timed out; load the project and bring Studio forward'));}},5000);
 });
}
function validate(handle,id,expectedContext) {
 if(!/^[0-9]+$/.test(id))throw new Error('Script ID must be a decimal string');
 if(expectedContext!==context)throw new Error('Studio context changed; reconnect and bind again');
 const entry=readTree(handle).find(script=>script.id===id);
 if(!entry)throw new Error('Script is no longer present in the Studio hierarchy');
 return entry;
}
Interceptor.attach(nativeAddress('editor_frame'),{
 onEnter(args){
  frame++;context=contextKey(args[5]);
  const job=queue.shift();if(!job)return;
  clearTimeout(job.timer);
  try{job.resolve(job.fn(args[5],args[4].readPointer(),args[6].readPointer()));}catch(e){job.reject(e);}
 }
});
rpc.exports={
 status(){return {pid:Process.id,module:Process.mainModule.path,frame,context,compatibility:VOJO_PROFILE};},
 list(){return enqueue(handle=>({context,scripts:readTree(handle)}));},
 snapshot(){return enqueue(handle=>{
  let bytes=0;
  const scripts=readTree(handle).filter(entry=>['ReplicatedStorage','StarterPlayerScripts','StarterCharacterScripts','ServerScriptService'].includes(entry.path.split('/')[0])).map(entry=>{
   const source=readSource(handle,entry.id);bytes+=unescape(encodeURIComponent(source)).length;
   if(bytes>64*1024*1024)throw new Error('Project sources exceed 64 MiB snapshot limit');
   return {...entry,source};
  });
  return {context,scripts};
 });},
 create(ctx,path,className,source){
  if(typeof source!=='string'||unescape(encodeURIComponent(source)).length>1048576)throw new Error('Source must be a string of at most 1 MiB');
  if(!scriptClasses.includes(className)||typeof path!=='string')throw new Error('Invalid script class or path');
  const parts=path.split('/');
  if(parts.length<2||parts.length>128||!services.includes(parts[0]))throw new Error('Expected a path under a supported service');
  for(const part of parts){
   if(!part||part==='.'||part==='..'||/[<>:"\\|?*\x00-\x1f]/.test(part)||/[. ]$/.test(part)||/^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i.test(part)||unescape(encodeURIComponent(part)).length>4096)throw new Error('Invalid path component');
  }
  return enqueue((handle,errors,dirty)=>{
   if(ctx!==context)throw new Error('Studio context changed; reconnect');
   const created=[];
   try{
    let nodes=readTree(handle,true),parent=null;
    for(let i=0;i<parts.length;i++){
     const currentPath=parts.slice(0,i+1).join('/'),final=i===parts.length-1;
     const matches=nodes.filter(node=>node.path.toLowerCase()===currentPath.toLowerCase());
     if(matches.length>1||matches.some(node=>node.path!==currentPath))throw new Error('Ambiguous or case-colliding Studio path: '+currentPath);
     if(matches.length){
      if(final)throw new Error('Studio target already exists: '+path);
      if(i===0?matches[0].class_name!==parts[0]:matches[0].class_name!=='Folder'&&!scriptClasses.includes(matches[0].class_name))throw new Error('Unsupported container blocks Studio path: '+currentPath);
      parent=matches[0];continue;
     }
     if(i===0)throw new Error('Studio service is missing: '+parts[0]);
     const expectedClass=final?className:'Folder';
     const id=createNode(handle,parent.id,expectedClass,parts[i]);created.push({id,path:currentPath});markDirty(dirty);
     nodes=readTree(handle,true);const entry=nodes.find(node=>node.id===id);
     if(!entry||entry.path!==currentPath||entry.class_name!==expectedClass)throw new Error('Created instance hierarchy readback mismatch');
     parent=entry;
     if(final){
      const bytes=Memory.allocUtf8String(source),length=unescape(encodeURIComponent(source)).length;
      if(!writeNative(handle,errors,uint64(id),bytes,uint64(length)))throw new Error('Studio rejected new script source');
      markDirty(dirty);const after=readSource(handle,id);
      if(after!==source)throw new Error('Created script source readback mismatch');
      return {...entry,context,source:after,created};
     }
    }
   }catch(error){
    if(created.length)throw new Error('Partial creation; inspect these instances before retrying: '+JSON.stringify(created)+'; '+error.message);
    throw error;
   }
  });
 },
 read(id,ctx){return enqueue(handle=>{const entry=validate(handle,id,ctx);return {...entry,context,source:readSource(handle,id)};});},
 apply(id,ctx,name,expected,source,path=null,className=null){
  if(typeof source!=='string'||typeof expected!=='string')throw new Error('Source strings required');
  const length=unescape(encodeURIComponent(source)).length;
  if(length>1048576)throw new Error('Source exceeds 1 MiB limit');
  return enqueue((handle,errors,dirty)=>{
   const entry=validate(handle,id,ctx);
   if(entry.name!==name)throw new Error('Script name changed; bind again');
   if(path!==null&&entry.path!==path)throw new Error('Script moved; preview again');
   if(className!==null&&entry.class_name!==className)throw new Error('Script class changed; preview again');
   const before=readSource(handle,id);
   if(before!==expected)throw new Error('Conflict: Studio source changed; bind again after review');
   if(before===source)return {id,changed:false,source:before};
   const bytes=Memory.allocUtf8String(source);
   if(!writeNative(handle,errors,uint64(id),bytes,uint64(length)))throw new Error('Studio rejected source');
   dirty.add(24).writeU8(1);dirty.add(8).writeU64(dirty.add(8).readU64().add(1));
   const after=readSource(handle,id);
   if(after!==source)throw new Error('Native write readback mismatch');
   return {id,changed:true,source:after};
  });
 }
};
