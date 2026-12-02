import {Rule} from './model';

function network(value:string):[number,number]|null {
 const [address,length]=value.split('/');
 const parts=address.split('.');
 if(parts.length!==4 || parts.some(o=>!(/^(0|[1-9]\d{0,2})$/.test(o))||Number(o)>255))return null;
 const bits=length===undefined?32:Number(length);
 if(!Number.isInteger(bits)||bits<0||bits>32)return null;
 return [parts.reduce((a,b)=>a*256+Number(b),0),bits];
}
export function covers(pattern:string,target:string){
 const a=pattern.trim().toLowerCase().replace(/\.+$/,''),b=target.trim().toLowerCase().replace(/\.+$/,'');
 if(a===b)return true;
 if(a.includes('/')){
  const outer=network(a),inner=network(b);
  if(!outer||!inner||outer[1]>inner[1])return false;
  const span=2**(32-outer[1]);
  return Math.floor(outer[0]/span)===Math.floor(inner[0]/span);
 }
 if(a.startsWith('*.')&&!b.includes('/')){
  const suffix=a.slice(2),name=b.replace(/^\*\./,'');
  return name===suffix||name.endsWith('.'+suffix);
 }
 if(b.endsWith('/32'))return a===b.split('/')[0];
 return false;
}
export function ruleEffects(rules:Rule[],saved:Rule[]){
 return rules.map((rule,i)=>{
  const prior=rules.findIndex((r,j)=>j<i&&covers(r.pattern,rule.pattern));
  const literal=!rule.pattern.startsWith('*.')&&!rule.pattern.includes('/');
  const before=literal?(saved.find(r=>covers(r.pattern,rule.pattern))?.route??'system'):null;
  const after=prior<0?rule.route:rules[prior].route;
  return {blockedBy:prior+1,before:before===after?null:before,after};
 });
}
