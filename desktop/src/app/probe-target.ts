export function probeTarget(input:string):{host:string;port:number;tls:boolean}{
 const value=input.trim();
 const invalid=()=>new Error('Nhập hostname, IPv4 hoặc URL http:// hay https:// hợp lệ.');
 let host:string,port:number,tls=true;
 if(/^https?:\/\//i.test(value)){
  // URL accepts extra slashes and backslashes; require an explicit, unambiguous authority.
  if(!/^https?:\/\/[^/\\?#\s]/i.test(value)||value.includes('\\')||/[\r\n\t]/.test(value))throw invalid();
  let url:URL;
  try{url=new URL(value);}catch{throw invalid();}
  if(url.username||url.password)throw new Error('Hãy bỏ thông tin đăng nhập khỏi URL.');
  tls=url.protocol==='https:';
  host=url.hostname;port=url.port?Number(url.port):(tls?443:80);
 }else{
  const authority=/^([a-z0-9._-]+)(?::(\d+))?$/i.exec(value);
  if(!authority)throw invalid();
  host=authority[1];port=authority[2]?Number(authority[2]):443;
 }
 host=host.toLowerCase().replace(/\.$/,'');
 if(host.length>253||!host.split('.').every(label=>/^[a-z0-9_-]{1,63}$/.test(label))||
    !Number.isInteger(port)||port<1||port>65535)throw invalid();
 return {host,port,tls};
}
