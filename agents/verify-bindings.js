// All checks finish before any NativeFunction or Interceptor is installed.
const base=Process.mainModule.base;
const modulePath=p=>p.replace(/^\\\\\?\\/,'').replace(/\//g,'\\').toLowerCase();
if(modulePath(Process.mainModule.path)!==modulePath(VOJO_MODULE_PATH))throw new Error('Loaded executable does not match verified file');
for(const [name,binding] of Object.entries(VOJO_BINDINGS)){
 const address=base.add(binding.rva),end=address.add(binding.pattern.length-1);
 if(binding.rva+binding.pattern.length>Process.mainModule.size)throw new Error('Binding outside executable: '+name);
 const range=Process.findRangeByAddress(address),lastRange=Process.findRangeByAddress(end);
 if(!range||!lastRange||!range.protection.includes('r')||!lastRange.protection.includes('r')||
    (binding.executable&&(!range.protection.includes('x')||!lastRange.protection.includes('x'))))throw new Error('Invalid binding protection: '+name);
 const bytes=new Uint8Array(address.readByteArray(binding.pattern.length));
 const masked=new Set();
 for(const relocation of binding.relocations){
  for(let i=0;i<8;i++)masked.add(relocation.offset+i);
  if(!address.add(relocation.offset).readPointer().equals(base.add(relocation.target_rva)))throw new Error('Loaded relocation changed: '+name);
 }
 for(let i=0;i<bytes.length;i++)if(!masked.has(i)&&bytes[i]!==binding.pattern[i])throw new Error('Loaded signature changed: '+name);
}
function nativeAddress(name){
 if(!Object.prototype.hasOwnProperty.call(VOJO_BINDINGS,name))throw new Error('Missing verified native binding: '+name);
 return base.add(VOJO_BINDINGS[name].rva);
}
