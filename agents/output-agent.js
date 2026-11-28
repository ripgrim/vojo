// Exact-build Output history collector; independent of project edits and pane visibility.
const appendOutputNative=new NativeFunction(nativeAddress('append_output'),'void',['pointer','uint8','pointer']);
const outputLevels={info:0,warning:1,error:2};
const outputQueue=[];
let outputFrames=0;
function outputMessage(resource,level,message){
 const history=resource.readPointer();
 const count=history.add(24).readU64().toNumber(),capacity=history.readU64().toNumber();
 if(count>2000||count>capacity)throw new Error('Unsupported Studio Output history layout');
 const bytes=unescape(encodeURIComponent(message)).length,keep=[];borrowed.add(keep);
 let buffer=null,consumed=false;
 try{
  const source=Memory.allocUtf8String(message),string=Memory.alloc(24);keep.push(source,string);
  buffer=allocateNative(ptr(0),8,uint64(Math.max(1,bytes)));
  if(buffer.isNull())throw new Error('Output allocation failed');
  if(bytes)Memory.copy(buffer,source,bytes);
  string.writeU64(Math.max(1,bytes));string.add(8).writePointer(buffer);string.add(16).writeU64(bytes);
  // The native append consumes the owned bytes and evicts old rows at its 2000 limit.
  const tick=resource.add(0x24).readU32();resource.add(0x10).readPointer().writeU32(tick);
  const optionalTick=resource.add(0x18).readPointer();if(!optionalTick.isNull())optionalTick.writeU32(tick);
  consumed=true;appendOutputNative(history,outputLevels[level],string);
  const size=history.add(24).readU64().toNumber(),cap=history.readU64().toNumber(),head=history.add(16).readU64().toNumber();
  if(size!==Math.min(count+1,2000)||size>cap)throw new Error('Output append count mismatch');
  const row=history.add(8).readPointer().add(((head+size-1)%cap)*112);
  const length=row.add(40).readU64().toNumber();
  if(length!==bytes||row.add(104).readU8()!==outputLevels[level]||(length?row.add(32).readPointer().readUtf8String(length):'')!==message)throw new Error('Output append readback mismatch');
  return{delivered:true,level,history_count:size,revision:history.add(32).readU64().toString()};
 }finally{
  if(buffer&&!buffer.isNull()&&!consumed)freeNative(getHeap(),0,buffer);
  borrowed.delete(keep);
 }
}
Interceptor.attach(nativeAddress('output_frame'),{
 onEnter(args){
  outputFrames++;
  // R9 is the scoped ResMut wrapper. Never retain its pointee after this callback.
  for(let n=0;n<8&&outputQueue.length;n++){
   const job=outputQueue.shift();clearTimeout(job.timer);
   try{job.resolve(outputMessage(args[3],job.level,job.message));}catch(e){job.reject(e);}
  }
 }
});
rpc.exports.output=(level,message)=>{
 if(!Object.prototype.hasOwnProperty.call(outputLevels,level))throw new Error('Output level must be info, warning or error');
 if(typeof message!=='string'||!message||unescape(encodeURIComponent(message)).length>2048||/[\x00-\x1f\x7f]/.test(message))throw new Error('Output message must be a single line of at most 2048 UTF-8 bytes');
 if(outputQueue.length>=32)throw new Error('Output queue full');
 return new Promise((resolve,reject)=>{
  const job={level,message,resolve,reject};outputQueue.push(job);
  job.timer=setTimeout(()=>{const i=outputQueue.indexOf(job);if(i>=0){outputQueue.splice(i,1);reject(new Error('Studio Output collector timed out'));}},5000);
 });
};
const sourceStatus=rpc.exports.status;
rpc.exports.status=()=>({...sourceStatus(),output_supported:true,output_frames:outputFrames});
