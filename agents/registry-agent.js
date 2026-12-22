// Read-only capture for the owned verifier. No registry entrypoint is invoked.
function captureClassRegistry(){
 const module=Process.mainModule,cache=new Map();
 const readable=(p,length,executable=false,immutable=false)=>{
  if(!Number.isSafeInteger(length)||length<1||length>1048576)throw new Error('Invalid registry read size');
  const end=p.add(length);if(end.compare(p)<=0)throw new Error('Registry pointer overflow');
  for(let cursor=p;cursor.compare(end)<0;){
   const key=cursor.toString().slice(0,-3);let range=cache.get(key);
   if(!range){range=Process.findRangeByAddress(cursor);if(range)cache.set(key,range);}
   if(!range||!range.protection.includes('r')||(executable&&!range.protection.includes('x'))||(immutable&&range.protection.includes('w')))throw new Error('Invalid registry memory protection');
   const next=range.base.add(range.size);if(next.compare(cursor)<=0)throw new Error('Invalid registry memory range');cursor=next;
  }
 };
 const address=(p,length=1,executable=false)=>{
  if(p.isNull()||p.compare(module.base)<0||p.add(length).compare(module.base.add(imageSize))>0)throw new Error('Registry descriptor outside Studio');
  readable(p,length,executable,true);return p.sub(module.base).toUInt32();
 };
 const text=(p,length)=>{if(!Number.isSafeInteger(length)||length<1||length>256)throw new Error('Invalid registry name length');address(p,length);return p.readUtf8String(length);};
 const callback=p=>p.isNull()?null:address(p,1,true);
 const describe=(descriptor,name)=>{
  address(descriptor,layout.creatable+1);
  if(text(descriptor.readPointer(),descriptor.add(8).readU64().toNumber())!==name)throw new Error('Registry name/descriptor mismatch');
  const result={class_name:name,descriptor:address(descriptor),properties:{},ancestry:[]};
  const rows=descriptor.add(0x30).readPointer(),count=descriptor.add(0x38).readU64().toNumber();
  if(!Number.isSafeInteger(count)||count>1024)throw new Error('Registry property count exceeds bound');
  if(count)address(rows,count*layout.stride);
  for(let i=count-1;i>=0;i--){
   const row=rows.add(i*layout.stride);if(hiddenProperty(row))continue;
   const property=text(row.add(layout.name).readPointer(),row.add(layout.name+8).readU64().toNumber());
   if((property!=='Name'&&property!=='Truss')||Object.prototype.hasOwnProperty.call(result.properties,property))continue;
   result.properties[property]={row:address(row),getter:callback(row.add(layout.get).readPointer()),setter:callback(row.add(layout.set).readPointer()),flags:row.add(layout.flags).readU8()};
  }
  let parent=descriptor;const seen=new Set();
  for(let depth=0;;depth++){
   const rva=address(parent,layout.creatable+1);if(depth>=32||seen.has(rva))throw new Error('Invalid registry ancestry');seen.add(rva);
   const getter=parent.add(0x40).readPointer(),hook=parent.add(0x58).readPointer();
   const ancestor={class_name:text(parent.readPointer(),parent.add(8).readU64().toNumber()),descriptor:rva,parent_getter:callback(getter),destruction_hook:callback(hook)};
   result.ancestry.push(ancestor);if(getter.isNull())break;
   if(macArm){address(getter,12,true);parent=armParent(getter);continue;}
   address(getter,8,true);const bytes=new Uint8Array(getter.readByteArray(8));
   if(bytes[0]!==0x48||(bytes[1]!==0x8d&&bytes[1]!==0x8b)||bytes[2]!==5||bytes[7]!==0xc3)throw new Error('Unverified registry parent getter');
   const target=getter.add(7+getter.add(3).readS32());
   if(bytes[1]===0x8b){ancestor.parent_slot=address(target,8);parent=target.readPointer();}else parent=target;
  }
  return result;
 };
 const locator=VOJO_LOCATORS.class_registry;
 if(!Number.isSafeInteger(locator)||locator<0||locator+(macArm?56:52)>imageSize)throw new Error('Missing verified registry locator');
 const root=module.base.add(locator);readable(root,macArm?56:52);
 if((macArm?root.add(48).readU64().toString()!=='0':root.add(48).readU32()!==0))throw new Error('Class registry is not initialized');
 const before=Array.from(new Uint8Array(root.readByteArray(macArm?56:52)));
 const controls=root.readPointer(),mask=root.add(8).readU64().toNumber(),count=root.add(24).readU64().toNumber(),capacity=mask+1;
 if(!Number.isSafeInteger(capacity)||capacity<1||capacity>16384||(capacity&(capacity-1))!==0||!Number.isSafeInteger(count)||count<1||count>capacity||!controls.and(macArm?7:15).isNull())throw new Error('Invalid initialized registry layout');
 readable(controls.sub(capacity*24),capacity*25+(macArm?8:16));
 const tags=new Uint8Array(controls.readByteArray(capacity)),classes={};let occupied=0;
 for(let i=0;i<capacity;i++){
  const tag=tags[i];if(tag>=128){if(tag!==128&&tag!==255)throw new Error('Unknown registry control byte');continue;}
  const row=controls.sub((i+1)*24),name=text(row.readPointer(),row.add(8).readU64().toNumber());
  if(Object.prototype.hasOwnProperty.call(classes,name))throw new Error('Duplicate registry class');
  Object.defineProperty(classes,name,{value:describe(row.add(16).readPointer(),name),enumerable:true});occupied++;
 }
 if(occupied!==count)throw new Error('Registry occupied count differs');
 const after=new Uint8Array(root.readByteArray(macArm?56:52));
 if(before.some((byte,i)=>byte!==after[i]))throw new Error('Registry changed during capture');
 return{classes};
}
rpc.exports.describe_registry=()=>enqueue(()=>{
 if(!VOJO_PROBE)throw new Error('Registry capture requires an owned probe');
 return captureClassRegistry();
});
rpc.exports.verify_registry=()=>{
 if(VOJO_PROBE||!VOJO_EXPECTED_REGISTRY)throw new Error('Missing approved registry receipt');
 const same=(a,b)=>{
  if(a===b)return true;if(!a||!b||typeof a!=='object'||typeof b!=='object'||Array.isArray(a)!==Array.isArray(b))return false;
  const left=Object.keys(a).sort(),right=Object.keys(b).sort();
  return left.length===right.length&&left.every((key,i)=>key===right[i]&&same(a[key],b[key]));
 };
 const actual=captureClassRegistry();
 if(!same(actual,VOJO_EXPECTED_REGISTRY))throw new Error('Live Studio class registry differs from the disposable proof');
 return{verified:true,classes:Object.keys(actual.classes).length};
};
