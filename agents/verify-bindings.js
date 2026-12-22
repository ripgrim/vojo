// All checks finish before any NativeFunction or Interceptor is installed.
const base=Process.mainModule.base;
const macArm=Process.platform==='darwin'&&Process.arch==='arm64';
if(macArm!==(typeof VOJO_PROFILE!=='undefined'&&VOJO_PROFILE.abi==='vortex-0.11.1-macos-arm64'))throw new Error('Loaded architecture does not match contract');
// Darwin reports __TEXT alone on some Frida versions. The two data segment
// ends come from the verified Mach-O, relative to the same slid header.
const imageSize=macArm?VOJO_LOCATORS.image_end:Process.mainModule.size;
if(macArm&&(!Number.isSafeInteger(imageSize)||Process.mainModule.size<VOJO_LOCATORS.text_end||imageSize<=VOJO_LOCATORS.text_end))throw new Error('Invalid Mach-O extent');
const modulePath=p=>macArm?p:p.replace(/^\\\\\?\\/,'').replace(/\//g,'\\').toLowerCase();
if(modulePath(Process.mainModule.path)!==modulePath(VOJO_MODULE_PATH))throw new Error('Loaded executable does not match verified file');
const verifiedMemoryRanges=[];
function verifiedRange(address){
 let range=verifiedMemoryRanges.find(r=>address.compare(r.base)>=0&&address.compare(r.base.add(r.size))<0);
 if(!range){range=Process.findRangeByAddress(address);if(range)verifiedMemoryRanges.push(range);}
 return range;
}
for(const [name,binding] of Object.entries(VOJO_BINDINGS)){
 if(!Number.isSafeInteger(binding.rva)||binding.rva<0||!Array.isArray(binding.pattern)||binding.pattern.length===0)throw new Error('Invalid binding: '+name);
 const address=base.add(binding.rva),end=address.add(binding.pattern.length-1);
 if(binding.rva+binding.pattern.length>(macArm?(binding.executable?VOJO_LOCATORS.text_end:VOJO_LOCATORS.const_end):imageSize))throw new Error('Binding outside executable: '+name);
 for(let cursor=address;cursor.compare(end)<=0;){
  const range=verifiedRange(cursor);
  if(!range||!range.protection.includes('r')||(binding.executable&&!range.protection.includes('x')))throw new Error('Invalid binding protection: '+name);
  if(macArm&&(range.protection.includes('w')||range.protection.includes('x')!==(binding.rva<VOJO_LOCATORS.text_end)||(range.file&&range.file.path!==VOJO_MODULE_PATH)))throw new Error('Invalid Mach-O mapping: '+name);
  const next=range.base.add(range.size);if(next.compare(cursor)<=0)throw new Error('Invalid binding memory range: '+name);cursor=next;
 }
 const bytes=new Uint8Array(address.readByteArray(binding.pattern.length));
 const masked=new Set();
 for(const relocation of binding.relocations){
  if(!Number.isSafeInteger(relocation.offset)||relocation.offset<0||relocation.offset+8>bytes.length||!Number.isSafeInteger(relocation.target_rva)||relocation.target_rva<0||relocation.target_rva>=imageSize)throw new Error('Invalid relocation: '+name);
  for(let i=0;i<8;i++)masked.add(relocation.offset+i);
  if(!address.add(relocation.offset).readPointer().equals(base.add(relocation.target_rva)))throw new Error('Loaded relocation changed: '+name);
 }
 for(let i=0;i<bytes.length;i++)if(!masked.has(i)&&bytes[i]!==binding.pattern[i])throw new Error('Loaded signature changed: '+name);
}
function nativeAddress(name){
 if(!Object.prototype.hasOwnProperty.call(VOJO_BINDINGS,name))throw new Error('Missing verified native binding: '+name);
 return base.add(VOJO_BINDINGS[name].rva);
}

// Decode an ADRP/ADD pair without invoking a descriptor callback.
function armAddress(pc,reg){
 const page=pc.readU32(),add=pc.add(4).readU32();
 if(((page&0x9f00001f)>>>0)!==0x90000000+reg||((add&0xffc003ff)>>>0)!==0x91000000+reg*33)throw new Error('Unverified descriptor address');
 const delta=((((page>>>5)&0x7ffff)<<2)|((page>>>29)&3))<<11>>11;
 return pc.sub(pc.toUInt32()&4095).add(delta*4096+((add>>>10)&4095));
}
function armParent(pc){
 if(pc.add(8).readU32()!==0xd65f03c0)throw new Error('Invalid parent getter');
 return armAddress(pc,0);
}
const layout=macArm
 ?{descriptor:40,creatable:146,factory:136,stride:136,hidden:122,name:72,get:24,set:32,flags:48}
 :{descriptor:128,creatable:114,factory:104,stride:128,hidden:114,name:64,get:16,set:24,flags:40};
function hiddenProperty(row){
 const flag=row.add(layout.hidden).readU8();
 return macArm?(flag&1)!==0:flag!==0;
}
