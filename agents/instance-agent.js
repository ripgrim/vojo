// Loaded in the same Frida script as agent.js. Verified native ABI only.
const setPropertyNative=resultFunction('set_property',8,['pointer','pointer']);
const dropPropertyNative=new NativeFunction(nativeAddress('drop_property'),'void',['pointer']);
const resolveInstanceNative=resultFunction('resolve_instance',7,['pointer','uint64']);
const dropResolvedNative=new NativeFunction(nativeAddress('drop_resolved'),'void',['pointer']);
const getPropertyNative=resultFunction('get_property',8,['pointer','pointer','uint64']);
const typeTags={Bool:0,Number:1,Integer:1,String:2,Vector3:3,Vector2:4,Color3:6,UDim:7,UDim2:8};
const typeLengths={Vector3:3,Vector2:2,Color3:3,UDim:2,UDim2:4};
const spec=(type,extra={})=>({type,...extra});
const commonProperties={Name:spec('String',{max_bytes:4096})};
const guiProperties={...commonProperties,Position:spec('UDim2'),Size:spec('UDim2'),AnchorPoint:spec('Vector2'),BackgroundColor3:spec('Color3'),BorderColor3:spec('Color3'),BackgroundTransparency:spec('Number',{min:0,max:1}),Rotation:spec('Number'),ZIndex:spec('Integer',{min:0,max:100000}),LayoutOrder:spec('Integer'),BorderSizePixel:spec('Integer',{min:0,max:10000}),Visible:spec('Bool'),ClipsDescendants:spec('Bool'),Active:spec('Bool')};
const textProperties={...guiProperties,Text:spec('String'),TextColor3:spec('Color3'),TextStrokeColor3:spec('Color3'),TextSize:spec('Number',{min:1,max:1000}),TextTransparency:spec('Number',{min:0,max:1}),TextStrokeTransparency:spec('Number',{min:0,max:1}),TextScaled:spec('Bool'),TextWrapped:spec('Bool'),RichText:spec('Bool')};
const imageProperties={...guiProperties,Image:spec('String'),ImageColor3:spec('Color3'),ImageTransparency:spec('Number',{min:0,max:1})};
const partProperties={...commonProperties,Position:spec('Vector3'),Size:spec('Vector3',{positive:true}),Orientation:spec('Vector3'),Color:spec('Color3'),Transparency:spec('Number',{min:0,max:1}),Anchored:spec('Bool'),CanCollide:spec('Bool'),CanTouch:spec('Bool'),CanQuery:spec('Bool'),CastShadow:spec('Bool'),Massless:spec('Bool'),Locked:spec('Bool')};
const classProperties={
 Folder:commonProperties,Model:commonProperties,RemoteEvent:commonProperties,RemoteFunction:commonProperties,
 Part:partProperties,
 MeshPart:{...partProperties,MeshId:spec('String',{max_bytes:1024}),TextureID:spec('String',{max_bytes:1024})},
 ScreenGui:{...commonProperties,Enabled:spec('Bool'),ResetOnSpawn:spec('Bool'),DisplayOrder:spec('Integer')},
 Frame:guiProperties,TextLabel:textProperties,TextButton:textProperties,ImageLabel:imageProperties,ImageButton:imageProperties,
 UICorner:{...commonProperties,CornerRadius:spec('UDim')}
};
const instanceSchema={classes:Object.fromEntries(Object.entries(classProperties).map(([name,properties])=>[name,{creatable:true,properties}])),limits:{properties_per_call:64,string_bytes:65536,udim_offset:100000},notes:['Direct editor changes, not file-based scene sync.','Read properties before updating. Partial changes are reported, not rolled back.','CFrame, enums, deletion, and arbitrary classes are not exposed.','Save/export in Studio to persist changes. Native undo history is reset by external writes.']};
function instanceId(id){if(typeof id!=='string'||!/^\d+$/.test(id)||id==='0'||uint64(id).toString()!==id)throw new Error('Invalid instance ID');return id;}
function instanceName(name){
 if(typeof name!=='string'||!name||name==='.'||name==='..'||/[<>:"/\\|?*\x00-\x1f]/.test(name)||/[. ]$/.test(name)||/^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\.|$)/i.test(name)||unescape(encodeURIComponent(name)).length>4096)throw new Error('Invalid instance name');
}
function propertySpec(klass,key){const p=classProperties[klass];if(!p||!Object.prototype.hasOwnProperty.call(p,key))throw new Error('Unsupported property '+klass+'.'+key);return p[key];}
function validateProperty(klass,key,value){
 const s=propertySpec(klass,key),t=s.type;
 if(t==='Bool'){if(typeof value!=='boolean')throw new Error('Expected Bool for '+key);}
 else if(t==='String'){if(typeof value!=='string'||unescape(encodeURIComponent(value)).length>(s.max_bytes||65536))throw new Error('Invalid String for '+key);if(key==='Name')instanceName(value);}
 else if(t==='Number'||t==='Integer'){
  if(typeof value!=='number'||!Number.isFinite(value)||(t==='Integer'&&(!Number.isInteger(value)||value< -2147483648||value>2147483647))||(s.min!==undefined&&value<s.min)||(s.max!==undefined&&value>s.max)||!Number.isFinite(Math.fround(value)))throw new Error('Invalid '+t+' for '+key);
 }else{
  if(!value||value.type!==t||Object.keys(value).sort().join(',')!=='type,value'||!Array.isArray(value.value)||value.value.length!==typeLengths[t]||!value.value.every(v=>typeof v==='number'&&Number.isFinite(v)&&Number.isFinite(Math.fround(v))))throw new Error('Invalid '+t+' for '+key);
  if(t==='Color3'&&value.value.some(v=>v<0||v>1))throw new Error('Color3 components must be between 0 and 1');
  if(s.positive&&value.value.some(v=>v<=0||v>100000))throw new Error('Size components must be positive and at most 100000');
  if((t==='UDim'||t==='UDim2')&&value.value.some((v,i)=>i%2&&(!Number.isInteger(v)||Math.abs(v)>100000)))throw new Error('UDim offsets must be integers in [-100000,100000]');
 }
}
function validateUpdates(klass,updates){if(!updates||typeof updates!=='object'||Array.isArray(updates)||Object.keys(updates).length>64)throw new Error('Invalid property object');for(const [k,v] of Object.entries(updates))validateProperty(klass,k,v);}
function decodeProperty(v,klass,key){
 const t=propertySpec(klass,key).type,tag=v.readU8();if(tag!==typeTags[t])throw new Error('Unexpected native type '+tag+' for '+klass+'.'+key);
 if(tag===0)return !!v.add(1).readU8();
 if(tag===1){const n=v.add(8).readDouble();if(!Number.isFinite(n))throw new Error('Non-finite native property');return n;}
 if(tag===2){const n=v.add(24).readU64().toNumber();if(n>1048576)throw new Error('Native property string exceeds 1 MiB');return n?v.add(16).readPointer().readUtf8String(n):'';}
 let value;
 if([3,4,6].includes(tag))value=Array.from({length:typeLengths[t]},(_,i)=>v.add(4+i*4).readFloat());
 if(tag===7)value=[v.add(4).readFloat(),v.add(8).readS32()];
 if(tag===8)value=[v.add(4).readFloat(),v.add(8).readS32(),v.add(12).readFloat(),v.add(16).readS32()];
 if(!value||!value.every(Number.isFinite))throw new Error('Unsupported native property value');
 return{type:t,value};
}
// The tree wrapper owns a valid temporary editor context. replaceFast is needed:
// nested Interceptor.attach callbacks are suppressed inside the frame callback.
// No context pointer survives the synchronous call or escapes to RPC clients.
let propertyReadJob=null;
function scopedPropertyRead(activeContext){
 const j=propertyReadJob;if(!j||j.ran||j.thread!==Process.getCurrentThreadId())return;j.ran=true;
 try{
  if(j.probeFailures){j.result=probeNativeFailures(activeContext,j.handle,j.entry);return;}
  const resolved=Memory.alloc(56);resolveInstanceNative(resolved,activeContext,uint64(j.entry.id));
  try{
   if(resolved.readS64().toString()!=='-1')throw new Error('Instance resolution failed');
   if(j.describe){j.result=describeResolved(resolved,j.entry);return;}
   j.result={};for(const key of j.names){
    const out=Memory.alloc(64),bytes=Memory.allocUtf8String(key);
    getPropertyNative(out,resolved.add(8),bytes,uint64(key.length));
    try{if(out.readU64().toString()!=='0')throw new Error('Studio rejected property read: '+key);j.result[key]=decodeProperty(out.add(16),j.entry.class_name,key);}finally{dropPropertyNative(out);}
   }
  }finally{dropResolvedNative(resolved);}
 }catch(error){j.error=error;}
}
let originalTreeInner;
const treeResult=macArm?Array(7).fill('uint64'):'pointer';
const treeArgs=macArm?['pointer','pointer']:['pointer','pointer','pointer'];
const treeInnerCallback=new NativeCallback((...args)=>{
 scopedPropertyRead(args[macArm?0:1]);
 return originalTreeInner(...args);
},treeResult,treeArgs);
const treeInnerOriginal=Interceptor.replaceFast(nativeAddress('tree_inner'),treeInnerCallback);
originalTreeInner=new NativeFunction(treeInnerOriginal,treeResult,treeArgs);
Interceptor.flush();
function propertyRecord(handle,entry,names){
 if(!Array.isArray(names)||names.length>64||new Set(names).size!==names.length)throw new Error('Invalid property list');
 for(const key of names)propertySpec(entry.class_name,key);
 if(!names.length)return{...entry,context,properties:{}};
 const j={entry,names,ran:false,thread:Process.getCurrentThreadId()};propertyReadJob=j;
 try{readTree(handle,true);}finally{propertyReadJob=null;}
 if(j.error)throw j.error;if(!j.ran)throw new Error('Studio property context unavailable');
 return{...entry,context,properties:j.result};
}
function currentInstance(handle,id,ctx){
 instanceId(id);if(ctx!==context)throw new Error('Studio context changed; reconnect');
 const entry=readTree(handle,true).find(n=>n.id===id);if(!entry)throw new Error('Instance is no longer present');return entry;
}
// Probe-only, scoped reads of the descriptors actually selected by Studio.
// This copies metadata; it never calls a factory or a guessed callback.
const descriptorRangeCache=new Map();
function describeResolved(resolved,entry){
 const module=Process.mainModule;
 const rva=(p,executable=false)=>{
  if(p.isNull()||p.compare(module.base)<0||p.compare(module.base.add(imageSize))>=0)throw new Error('Descriptor pointer outside Studio module');
  const page=p.toString().slice(0,-3);
  let range=descriptorRangeCache.get(page);
  if(!range){range=Process.findRangeByAddress(p);if(range)descriptorRangeCache.set(page,range);}
  if(!range||!range.protection.includes('r')||(executable&&!range.protection.includes('x')))throw new Error('Invalid descriptor pointer permissions');
  return p.sub(module.base).toUInt32();
 };
 const text=(p,n)=>{if(n<1||n>256)throw new Error('Invalid descriptor name length');rva(p);rva(p.add(n-1));return p.readUtf8String(n);};
 const allocation=resolved.add(8).readPointer(),vtable=resolved.add(16).readPointer();rva(vtable);rva(vtable.add(23));
 const alignment=vtable.add(16).readU64().toNumber(),size=vtable.add(8).readU64().toNumber();
 if(alignment<1||alignment>4096||(alignment&(alignment-1))!==0||size>1048576)throw new Error('Unsupported Rc vtable metadata');
 const bodyOffset=(alignment-1)&~15;
 const descriptor=allocation.add(bodyOffset+layout.descriptor).readPointer();rva(descriptor);rva(descriptor.add(layout.creatable));
 const klass=text(descriptor.readPointer(),descriptor.add(8).readU64().toNumber());
 if(klass!==entry.class_name)throw new Error('Resolved descriptor class mismatch');
 const rows=descriptor.add(0x30).readPointer(),count=descriptor.add(0x38).readU64().toNumber();
 if(count>512)throw new Error('Descriptor has too many properties');
 const wanted=new Set(['Name','Parent',...Object.keys(classProperties[klass]||{})]);
 const properties={};
 for(let i=count-1;i>=0;i--){
  const row=rows.add(i*layout.stride);rva(row);rva(row.add(layout.stride-1));
  if(hiddenProperty(row))continue;
  const name=text(row.add(layout.name).readPointer(),row.add(layout.name+8).readU64().toNumber());
  if(!wanted.has(name)||Object.prototype.hasOwnProperty.call(properties,name))continue;
  const getter=row.add(layout.get).readPointer(),setter=row.add(layout.set).readPointer();
  properties[name]={row:rva(row),getter:getter.isNull()?null:rva(getter,true),setter:setter.isNull()?null:rva(setter,true),flags:row.add(layout.flags).readU8()};
 }
 for(const name of wanted)if(!Object.prototype.hasOwnProperty.call(properties,name))throw new Error('Missing selected descriptor: '+klass+'.'+name);
 const destructor=vtable.readPointer();
 const ancestry=[],seen=new Set();let current=descriptor;
 for(let depth=0;;depth++){
  const address=rva(current);rva(current.add(layout.creatable));
  if(depth>=32||seen.has(address))throw new Error('Invalid descriptor ancestry');seen.add(address);
  const parent=current.add(0x40).readPointer(),hook=current.add(0x58).readPointer();
  const item={class_name:text(current.readPointer(),current.add(8).readU64().toNumber()),descriptor:address,
   parent_getter:parent.isNull()?null:rva(parent,true),destruction_hook:hook.isNull()?null:rva(hook,true)};
  ancestry.push(item);if(parent.isNull())break;
  if(macArm){rva(parent.add(11),true);current=armParent(parent);continue;}
  rva(parent.add(7),true);const bytes=new Uint8Array(parent.readByteArray(8));
  if(bytes[0]!==0x48||(bytes[1]!==0x8d&&bytes[1]!==0x8b)||bytes[2]!==5||bytes[7]!==0xc3)throw new Error('Unverified parent descriptor getter');
  const target=parent.add(7+parent.add(3).readS32());rva(target);
  if(bytes[1]===0x8b){rva(target.add(7));item.parent_slot=rva(target);current=target.readPointer();}
  else current=target;
 }
 let sourceCast=null;
 if(scriptClasses.includes(klass)){
  rva(vtable.add(0x27));const callback=vtable.add(0x20).readPointer();rva(callback,true);rva(callback.add(122),true);
  let castTable;
  if(macArm){
   rva(callback.add(0x9b),true);castTable=armAddress(callback.add(0x94),14);
  }else{
  const instruction=callback.add(0x60),bytes=new Uint8Array(instruction.readByteArray(8));
  if(bytes[0]!==0x48||bytes[1]!==0x8d||bytes[2]!==0x15||bytes[7]!==0xc3)throw new Error('Unverified source cast return');
  castTable=instruction.add(7+instruction.add(3).readS32());
  }
  rva(castTable);rva(castTable.add(31));
  const castDrop=castTable.readPointer(),typeId=castTable.add(24).readPointer();
  sourceCast={callback:rva(callback,true),vtable:rva(castTable),size:castTable.add(8).readU64().toNumber(),alignment:castTable.add(16).readU64().toNumber(),
   destructor:castDrop.isNull()?null:rva(castDrop,true),type_id_callback:rva(typeId,true)};
 }
 return{class_name:klass,descriptor:rva(descriptor),creatable:descriptor.add(layout.creatable).readU8(),factory:rva(descriptor.add(layout.factory).readPointer(),true),
  instance_vtable:{rva:rva(vtable),size,alignment,destructor:destructor.isNull()?null:rva(destructor,true)},properties,ancestry,source_cast:sourceCast};
}
rpc.exports.describe=()=>enqueue(handle=>{
 if(!VOJO_PROBE)throw new Error('Descriptor capture is available only in a disposable probe');
 const classes=new Set([...Object.keys(classProperties),...scriptClasses]),found={};
 for(const entry of readTree(handle,true)){
  if(!classes.has(entry.class_name)||Object.prototype.hasOwnProperty.call(found,entry.class_name))continue;
  send({probe_step:entry.class_name});
  const j={entry,describe:true,ran:false,thread:Process.getCurrentThreadId()};propertyReadJob=j;
  try{readTree(handle,true);}finally{propertyReadJob=null;}
  if(j.error)throw j.error;if(!j.ran)throw new Error('Descriptor context unavailable');found[entry.class_name]=j.result;
 }
 for(const klass of classes)if(!found[klass])throw new Error('Probe instance missing for '+klass);
 return found;
});
function sameIdentity(a,b){return ['id','name','path','class_name','parent_id'].every(k=>a[k]===b[k]);}
function sameValue(a,b,tolerant=false){
 if(typeof a==='number'&&typeof b==='number')return tolerant?Math.abs(a-b)<=1e-5*Math.max(1,Math.abs(a),Math.abs(b)):a===b;
 if(a&&b&&typeof a==='object'&&typeof b==='object')return Object.keys(a).length===Object.keys(b).length&&Object.keys(a).every(k=>Object.prototype.hasOwnProperty.call(b,k)&&sameValue(a[k],b[k],tolerant));return a===b;
}
function reviewedInstance(handle,id,ctx,expected){
 const entry=currentInstance(handle,id,ctx);if(!entry.parent_id||!classProperties[entry.class_name])throw new Error('This instance class cannot be edited');
 if(!sameIdentity(entry,expected)||expected.context!==context)throw new Error('Conflict: instance hierarchy changed');
 const record=propertyRecord(handle,entry,Object.keys(expected.properties));if(!sameValue(record.properties,expected.properties))throw new Error('Conflict: Studio properties changed');return record;
}
function placement(handle,entry,parent,name){
 const nodes=readTree(handle,true),seen=new Set();let cursor=parent;
 while(cursor){if((entry&&cursor.id===entry.id)||seen.has(cursor.id))throw new Error('Hierarchy cycle rejected');seen.add(cursor.id);cursor=nodes.find(n=>n.id===cursor.parent_id);}
 if(!classProperties[parent.class_name]&&parent.parent_id!==null)throw new Error('Unsupported parent class');
 if(nodes.some(n=>n.parent_id===parent.id&&(!entry||n.id!==entry.id)&&n.name.toLowerCase()===name.toLowerCase()))throw new Error('Sibling name already exists');
 if(entry&&nodes.some(n=>scriptClasses.includes(n.class_name)&&n.path.startsWith(entry.path+'/')))throw new Error('Use script synchronization to move or rename containers with scripts');
}
function writeProperty(handle,id,key,value,klass){
 const keep=[];borrowed.add(keep);
 try{
  const out=Memory.alloc(64),closure=Memory.alloc(24),target=Memory.alloc(8),keyString=Memory.alloc(24),keyBytes=Memory.allocUtf8String(key),v=Memory.alloc(48);keep.push(out,closure,target,keyString,keyBytes,v);
  target.writeU64(uint64(id));keyString.add(8).writePointer(keyBytes);keyString.add(16).writeU64(key.length);
  if(key==='Parent'){v.writeU8(255);v.add(8).writeU64(uint64(value));}
  else{
   const t=propertySpec(klass,key).type,tag=typeTags[t];v.writeU8(tag);
   if(tag===0)v.add(1).writeU8(value?1:0);
   else if(tag===1)v.add(8).writeDouble(value);
   else if(tag===2){const b=Memory.allocUtf8String(value);keep.push(b);v.add(16).writePointer(b);v.add(24).writeU64(unescape(encodeURIComponent(value)).length);}
   else if([3,4,6].includes(tag))value.value.forEach((n,i)=>v.add(4+i*4).writeFloat(n));
   else if(tag===7){v.add(4).writeFloat(value.value[0]);v.add(8).writeS32(value.value[1]);}
   else if(tag===8){v.add(4).writeFloat(value.value[0]);v.add(8).writeS32(value.value[1]);v.add(12).writeFloat(value.value[2]);v.add(16).writeS32(value.value[3]);}
  }
  closure.writePointer(target);closure.add(8).writePointer(keyString);closure.add(16).writePointer(v);
  setPropertyNative(out,handle.readPointer(),closure);
  try{if(out.readU64().toString()!=='0')throw new Error('Studio rejected property write: '+key);}finally{dropPropertyNative(out);}
 }finally{borrowed.delete(keep);}
}
const assetPrefixes={MeshId:'/mesh/',TextureID:'/texture/'};
function canonical(klass,key,value){return klass==='MeshPart'&&assetPrefixes[key]&&/^[0-9]+$/.test(value)?assetPrefixes[key]+value:value;}
function applyProperties(handle,dirty,entry,updates,names){
 const applied=[];let error=null,record=null;
 try{
  for(const [key,raw] of Object.entries(updates)){
   const value=canonical(entry.class_name,key,raw);
   const current=propertyRecord(handle,currentInstance(handle,entry.id,context),[key]);
   if(sameValue(current.properties[key],value))continue;
   writeProperty(handle,entry.id,key,value,entry.class_name);applied.push(key);markDirty(dirty);
   const after=propertyRecord(handle,currentInstance(handle,entry.id,context),[key]);
   if(!sameValue(after.properties[key],value,true))throw new Error('Property readback differs from request: '+key+' (read '+JSON.stringify(after.properties[key])+')');
  }
 }catch(e){error=String(e);}
 try{record=propertyRecord(handle,currentInstance(handle,entry.id,context),names);}catch(e){error=(error?error+'; ':'')+'Readback failed: '+String(e);}
 return{complete:!error,changed:applied.length>0,applied,instance:record,...(error?{partial:applied.length>0,error}:{})};
}
rpc.exports.schema=()=>instanceSchema;
function probeNativeFailures(activeContext,handle,entry){
 const guarded=size=>{
  const allocation=Memory.alloc(size+32),pointer=allocation.add(16);
  allocation.writeByteArray(new Uint8Array(size+32).fill(0xa5));pointer.writeByteArray(new Uint8Array(size));
  return{allocation,pointer,check(){for(const p of [allocation,pointer.add(size)])if(new Uint8Array(p.readByteArray(16)).some(b=>b!==0xa5))throw new Error('Native result buffer overrun');}};
 };
 const checks={};
 const missing=guarded(56);resolveInstanceNative(missing.pointer,activeContext,uint64('18446744073709551615'));missing.check();
 try{if(missing.pointer.readS64().toString()==='-1')throw new Error('Missing instance unexpectedly resolved');checks.resolution_rejected=true;}finally{dropResolvedNative(missing.pointer);missing.check();}
 const resolved=guarded(56);resolveInstanceNative(resolved.pointer,activeContext,uint64(entry.id));resolved.check();
 try{
  if(resolved.pointer.readS64().toString()!=='-1')throw new Error('Probe instance resolution failed');
  const key='VojoMissingProperty_CompatibilityProbe',keyBytes=Memory.allocUtf8String(key),out=guarded(64);
  getPropertyNative(out.pointer,resolved.pointer.add(8),keyBytes,uint64(key.length));out.check();
  try{if(out.pointer.readU64().toString()==='0')throw new Error('Missing property unexpectedly resolved');checks.property_read_rejected=true;}finally{dropPropertyNative(out.pointer);out.check();}
  const written=guarded(64),target=Memory.alloc(8),keyString=Memory.alloc(24),value=Memory.alloc(48),closure=Memory.alloc(24),text=Memory.allocUtf8String('borrowed probe value');
  target.writeU64(uint64(entry.id));keyString.writeU64(0);keyString.add(8).writePointer(keyBytes);keyString.add(16).writeU64(key.length);
  value.writeU8(2);value.add(8).writeU64(0);value.add(16).writePointer(text);value.add(24).writeU64(20);
  closure.writePointer(target);closure.add(8).writePointer(keyString);closure.add(16).writePointer(value);
  setPropertyNative(written.pointer,handle.readPointer(),closure);written.check();
  try{if(written.pointer.readU64().toString()==='0')throw new Error('Missing property unexpectedly accepted');checks.property_write_rejected=true;}finally{dropPropertyNative(written.pointer);written.check();}
 }finally{dropResolvedNative(resolved.pointer);resolved.check();}
 const created=guarded(56);
 try{createNode(handle,entry.parent_id,'VojoMissingClass_CompatibilityProbe','RejectedProbe',created);throw new Error('Missing class unexpectedly created');}
 catch(error){if(!String(error).includes('Studio creation failed (native variant'))throw error;checks.creation_rejected=true;}
 created.check();checks.canaries_intact=true;return checks;
}
rpc.exports.probe_failures=id=>enqueue(handle=>{
 if(!VOJO_PROBE)throw new Error('Native rejection tests require an owned probe');
 const entry=readTree(handle,true).find(row=>row.id===id);if(!entry)throw new Error('Missing disposable probe instance');
 const job={probeFailures:true,handle,entry,ran:false,thread:Process.getCurrentThreadId()};propertyReadJob=job;
 try{readTree(handle,true);}finally{propertyReadJob=null;}
 if(job.error)throw job.error;if(!job.ran)throw new Error('Native rejection context unavailable');return job.result;
});
rpc.exports.instances=()=>enqueue(handle=>({context,instances:readTree(handle,true)}));
rpc.exports.properties=(id,ctx,names)=>enqueue(handle=>propertyRecord(handle,currentInstance(handle,id,ctx),names));
rpc.exports.editProperties=(id,ctx,expected,updates)=>enqueue((handle,errors,dirty)=>{
 const record=reviewedInstance(handle,id,ctx,expected);validateUpdates(record.class_name,updates);
 if(Object.keys(updates).some(k=>!Object.prototype.hasOwnProperty.call(expected.properties,k)))throw new Error('Read every property before updating');
 if(updates.Name!==undefined){const parent=currentInstance(handle,record.parent_id,ctx);placement(handle,record,parent,updates.Name);}
 return applyProperties(handle,dirty,record,updates,Object.keys(expected.properties));
});
rpc.exports.createInstance=(ctx,parentId,klass,name,updates,expectedParent)=>enqueue((handle,errors,dirty)=>{
 if(!Object.prototype.hasOwnProperty.call(classProperties,klass))throw new Error('Unsupported creation class');instanceName(name);validateUpdates(klass,updates);
 if(Object.prototype.hasOwnProperty.call(updates,'Name'))throw new Error('Supply creation name separately');
 const parent=currentInstance(handle,parentId,ctx);if(!sameIdentity(parent,expectedParent))throw new Error('Conflict: parent changed');placement(handle,null,parent,name);
 const id=createNode(handle,parentId,klass,name);markDirty(dirty);
 try{
  const entry=currentInstance(handle,id,ctx);if(entry.parent_id!==parentId||entry.name!==name||entry.class_name!==klass)throw new Error('Created instance identity mismatch');
  const result=applyProperties(handle,dirty,entry,updates,['Name',...Object.keys(updates)]);
  return{...result,changed:true,created_id:id,...(!result.complete?{partial:true}:{})};
 }catch(e){return{complete:false,changed:true,partial:true,created_id:id,applied:[],error:String(e)};}
});
rpc.exports.reparentInstance=(id,ctx,expected,parentId,expectedParent)=>enqueue((handle,errors,dirty)=>{
 const record=reviewedInstance(handle,id,ctx,expected),parent=currentInstance(handle,parentId,ctx);
 if(!sameIdentity(parent,expectedParent))throw new Error('Conflict: parent changed');placement(handle,record,parent,record.name);
 if(record.parent_id===parentId)return{complete:true,changed:false,applied:[],instance:record};
 let changed=false;
 try{
  writeProperty(handle,id,'Parent',parentId,record.class_name);changed=true;markDirty(dirty);
  const entry=currentInstance(handle,id,ctx);if(entry.parent_id!==parentId)throw new Error('Parent readback mismatch');
  return{complete:true,changed:true,applied:['Parent'],instance:propertyRecord(handle,entry,Object.keys(expected.properties))};
 }catch(e){return{complete:false,changed,partial:changed,applied:changed?['Parent']:[],error:String(e)};}
});
