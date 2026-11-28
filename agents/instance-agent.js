// Loaded in the same Frida script as agent.js. Verified native ABI only.
const setPropertyNative=new NativeFunction(nativeAddress('set_property'),'pointer',['pointer','pointer','pointer']);
const dropPropertyNative=new NativeFunction(nativeAddress('drop_property'),'void',['pointer']);
const resolveInstanceNative=new NativeFunction(nativeAddress('resolve_instance'),'pointer',['pointer','pointer','uint64']);
const dropResolvedNative=new NativeFunction(nativeAddress('drop_resolved'),'void',['pointer']);
const getPropertyNative=new NativeFunction(nativeAddress('get_property'),'pointer',['pointer','pointer','pointer','uint64']);
const typeTags={Bool:0,Number:1,Integer:1,String:2,Vector3:3,Vector2:4,Color3:6,UDim:7,UDim2:8};
const typeLengths={Vector3:3,Vector2:2,Color3:3,UDim:2,UDim2:4};
const spec=(type,extra={})=>({type,...extra});
const commonProperties={Name:spec('String',{max_bytes:4096})};
const guiProperties={...commonProperties,Position:spec('UDim2'),Size:spec('UDim2'),AnchorPoint:spec('Vector2'),BackgroundColor3:spec('Color3'),BorderColor3:spec('Color3'),BackgroundTransparency:spec('Number',{min:0,max:1}),Rotation:spec('Number'),ZIndex:spec('Integer',{min:0,max:100000}),LayoutOrder:spec('Integer'),BorderSizePixel:spec('Integer',{min:0,max:10000}),Visible:spec('Bool'),ClipsDescendants:spec('Bool'),Active:spec('Bool')};
const textProperties={...guiProperties,Text:spec('String'),TextColor3:spec('Color3'),TextStrokeColor3:spec('Color3'),TextSize:spec('Number',{min:1,max:1000}),TextTransparency:spec('Number',{min:0,max:1}),TextStrokeTransparency:spec('Number',{min:0,max:1}),TextScaled:spec('Bool'),TextWrapped:spec('Bool'),RichText:spec('Bool')};
const imageProperties={...guiProperties,Image:spec('String'),ImageColor3:spec('Color3'),ImageTransparency:spec('Number',{min:0,max:1})};
const classProperties={
 Folder:commonProperties,Model:commonProperties,
 Part:{...commonProperties,Position:spec('Vector3'),Size:spec('Vector3',{positive:true}),Orientation:spec('Vector3'),Color:spec('Color3'),Transparency:spec('Number',{min:0,max:1}),Anchored:spec('Bool'),CanCollide:spec('Bool'),CanTouch:spec('Bool'),CanQuery:spec('Bool'),CastShadow:spec('Bool'),Massless:spec('Bool'),Locked:spec('Bool')},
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
 const t=propertySpec(klass,key).type,tag=v.readU8();if(tag!==typeTags[t])throw new Error('Unexpected native type for '+klass+'.'+key);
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
  const resolved=Memory.alloc(56);resolveInstanceNative(resolved,activeContext,uint64(j.entry.id));
  try{
   if(resolved.readS64().toString()!=='-1')throw new Error('Instance resolution failed');
   j.result={};for(const key of j.names){
    const out=Memory.alloc(64),bytes=Memory.allocUtf8String(key);
    getPropertyNative(out,resolved.add(8),bytes,uint64(key.length));
    try{if(out.readU64().toString()!=='0')throw new Error('Studio rejected property read: '+key);j.result[key]=decodeProperty(out.add(16),j.entry.class_name,key);}finally{dropPropertyNative(out);}
   }
  }finally{dropResolvedNative(resolved);}
 }catch(error){j.error=error;}
}
let originalTreeInner;
const treeInnerCallback=new NativeCallback((out,ctx,closure)=>{scopedPropertyRead(ctx);return originalTreeInner(out,ctx,closure);},'pointer',['pointer','pointer','pointer']);
const treeInnerOriginal=Interceptor.replaceFast(nativeAddress('tree_inner'),treeInnerCallback);
originalTreeInner=new NativeFunction(treeInnerOriginal,'pointer',['pointer','pointer','pointer']);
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
function applyProperties(handle,dirty,entry,updates,names){
 const applied=[];let error=null,record=null;
 try{
  for(const [key,value] of Object.entries(updates)){
   const current=propertyRecord(handle,currentInstance(handle,entry.id,context),[key]);
   if(sameValue(current.properties[key],value))continue;
   writeProperty(handle,entry.id,key,value,entry.class_name);applied.push(key);markDirty(dirty);
   const after=propertyRecord(handle,currentInstance(handle,entry.id,context),[key]);
   if(!sameValue(after.properties[key],value,true))throw new Error('Property readback differs from request: '+key);
  }
 }catch(e){error=String(e);}
 try{record=propertyRecord(handle,currentInstance(handle,entry.id,context),names);}catch(e){error=(error?error+'; ':'')+'Readback failed: '+String(e);}
 return{complete:!error,changed:applied.length>0,applied,instance:record,...(error?{partial:applied.length>0,error}:{})};
}
rpc.exports.schema=()=>instanceSchema;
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
