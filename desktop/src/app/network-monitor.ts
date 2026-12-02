import {Component,computed,inject,OnDestroy,OnInit,signal} from '@angular/core';
import {DatePipe} from '@angular/common';
import {FormsModule} from '@angular/forms';
import {Gateway} from './gateway';
import {Select} from './select';

interface Counters {id:string;name:string;received:string;sent:string}
interface Endpoint {pid:number;process:string;local:string;remote:string|null;state:string;app:string;path:string;evidence:string}
interface Report {name:string;received:number;sent:number;millis:number;peakDown:number;peakUp:number}
interface TraceItem {time:number;kind:string;detail:string}
interface IncidentReview {rows:TraceItem[];highlights:TraceItem[];highlightsOmitted:number;omitted:number;skipped:number}
interface StabilityRow {id:string;name:string;losses:number;observedSecs:number;longestSecs:number;tcpSecs:number|null;tcpTarget:string|null}
interface StabilityReport {rows:StabilityRow[];warning:string|null}
function localInput(time:number){
 const d=new Date(time);return new Date(time-d.getTimezoneOffset()*60000).toISOString().slice(0,19);
}
interface Snapshot {usb_verification?:string;reports:Record<string,Report>;reconnect:boolean;interfaces:Counters[];endpoints:Endpoint[];warnings:string[];events:Incident[];targets:string[]}
interface Incident {time:number;kind:string;detail:string}
interface HealthStep {label:string;status:'ok'|'fail'|'unknown';detail:string}
interface Rate {down:number;up:number}
interface History {sample:Counters;time:number;points:Rate[]}

@Component({selector:'nb-network-monitor',standalone:true,imports:[FormsModule,Select,DatePipe],templateUrl:'./network-monitor.html'})
export class NetworkMonitor implements OnInit,OnDestroy {
 private readonly api=inject(Gateway);
 readonly snapshot=signal<Snapshot|null>(null);
 readonly histories=signal(new Map<string,History>());
 readonly adapterId=signal('');
 readonly filter=signal('');
 readonly incidentTime=signal(localInput(Date.now()));
 readonly days=signal(1);
 readonly stability=signal<StabilityReport|null>(null);
 readonly stabilityError=signal('');
 private reportRequest=0;
 private reportTimer:ReturnType<typeof setInterval>|undefined;
 async loadStability(days=this.days()){
  if(this.days()!==days){this.days.set(days);this.stability.set(null);}
  const ticket=++this.reportRequest;
  try{
   const report=await this.api.invoke<StabilityReport>('stability_report',{days});
   if(!this.disposed&&ticket===this.reportRequest){this.stability.set(report);this.stabilityError.set('');}
  }catch(e){if(!this.disposed&&ticket===this.reportRequest)this.stabilityError.set(String(e));}
 }
 readonly incidentApp=signal('teams');
 readonly incidentOptions=[{label:'Teams',value:'teams'},{label:'Tất cả ứng dụng',value:'all'}];
 readonly reviewing=signal(false);
 readonly review=signal<IncidentReview|null>(null);
 readonly reviewError=signal('');
 readonly marked=signal<number|null>(null);
 async reviewIncident(mark=false){
  const center=mark?Date.now():new Date(this.incidentTime()).getTime();
  if(this.reviewing()||!Number.isFinite(center)||center<0)return;
  this.reviewing.set(true);this.reviewError.set('');this.review.set(null);
  try{
   if(mark){
    document.getElementById('incident-panel')?.scrollIntoView({block:'start'});
    this.incidentTime.set(localInput(center));this.marked.set(null);
    await this.api.invoke('mark_incident',{time:center});
    this.marked.set(center);
   }
   this.review.set(await this.api.invoke<IncidentReview>('incident_review',{center,teamsOnly:this.incidentApp()==='teams'}));
  }
  catch(e){this.reviewError.set(String(e));}
  finally{this.reviewing.set(false);}
 }
 readonly listeners=signal(false);
 readonly paused=signal(false);
 readonly error=signal('');
 readonly limit=signal(50);
 readonly updated=signal('');
 readonly options=computed(()=>{
  const snapshot=this.snapshot();
  if(!snapshot)return [];
  const active=new Set(snapshot.interfaces.map(a=>a.id));
  return [...snapshot.interfaces.map(a=>({label:a.name,value:a.id})),...Object.entries(snapshot.reports).filter(([id])=>!active.has(id)).map(([id,r])=>({label:r.name+' · đã ngắt',value:id}))];
 });
 readonly report=computed(()=>this.snapshot()?.reports[this.adapterId()]);
 readonly reconnectBusy=signal(false);
 readonly reconnectError=signal('');
 readonly folderStatus=signal('');
 async openTraceFolder(){
  this.folderStatus.set('');
  try{await this.api.invoke('open_trace_folder');}
  catch(e){this.folderStatus.set(e instanceof Error?e.message:String(e));}
 }
 readonly copyStatus=signal('');
 readonly copyingReport=signal(true);
 async toggleReconnect(){
  if(this.reconnectBusy())return;
  this.reconnectBusy.set(true);this.reconnectError.set('');
  try{
   const enabled=await this.api.invoke<boolean>('set_usb_reconnect',{enabled:!this.snapshot()?.reconnect});
   this.generation++;
   this.snapshot.update(s=>s?{...s,reconnect:enabled}:s);
  }catch(e){this.reconnectError.set(String(e));}finally{this.reconnectBusy.set(false);}
 }
 mbps(bytesPerSecond:number){return (bytesPerSecond*8/1_000_000).toLocaleString('vi-VN',{maximumFractionDigits:3})+' Mbps';}
 average(bytes:number,ms:number){return ms?this.mbps(bytes*1000/ms):'—';}
 duration(ms:number){const s=Math.floor(ms/1000);return [Math.floor(s/3600),Math.floor(s/60)%60,s%60].map(x=>String(x).padStart(2,'0')).join(':');}
 async copy(report:boolean){
  this.copyStatus.set('');this.copyingReport.set(report);
  const s=this.snapshot();
  if(!s)return;
  let lines:string[];
  if(report){
   const r=this.report();
   if(!r?.millis)return;
   lines=['NetBridge · Báo cáo lưu lượng · '+new Date().toISOString(),r.name+' · '+this.duration(r.millis),
    'Trung bình nhận / gửi · '+this.average(r.received,r.millis)+' / '+this.average(r.sent,r.millis),
    'Đỉnh nhận / gửi · '+this.mbps(r.peakDown)+' / '+this.mbps(r.peakUp),
    'Tổng nhận / gửi · '+this.bytes(r.received)+' / '+this.bytes(r.sent)];
  }else{
   lines=s.events.map(e=>[new Date(e.time*1000).toISOString(),e.kind,e.detail].join(' · '));
  }
  try{await navigator.clipboard.writeText(lines.join('\n'));this.copyStatus.set(report?'Đã sao chép báo cáo.':'Đã sao chép nhật ký.');}
  catch{this.copyStatus.set('Chưa sao chép được. Kiểm tra quyền clipboard.');}
 }
 readonly current=computed(()=>this.histories().get(this.adapterId()));
 readonly rate=computed(()=>this.current()?.points.at(-1));
 readonly lines=computed(()=>{
  const points=this.current()?.points??[];
  const peak=Math.max(1,...points.map(p=>Math.max(p.down,p.up)));
  const line=(field:keyof Rate)=>points.map((p,i)=>((30-points.length+i)*300/29).toFixed(1)+','+(60-p[field]/peak*55).toFixed(1)).join(' ');
  return {down:line('down'),up:line('up'),peak};
 });
 readonly appFilter=signal('');
 readonly apps=computed(()=>{
  const apps=new Set(this.snapshot()?.endpoints.map(row=>row.app).filter(Boolean));
  if(this.appFilter())apps.add(this.appFilter());
  return [{value:'',label:'Tất cả ứng dụng'},...Array.from(apps).sort().map(app=>({value:app,label:app}))];
 });
 readonly healthTarget=signal('');
 readonly healthOptions=computed(()=>(this.snapshot()?.targets??[]).map(t=>({value:t,label:t})));
 readonly health=signal<HealthStep[]>([]);
 readonly checking=signal(false);
 readonly checked=signal('');
 readonly healthError=signal('');
 readonly expanded=signal('');
 readonly showAllEvents=signal(false);
 rowKey(row:Endpoint){return [row.pid,row.local,row.remote].join('|');}
 setHealthTarget(value:string){this.healthTarget.set(value);this.health.set([]);this.checked.set('');this.healthError.set('');}
 async checkUsb(){
  if(this.checking())return;
  this.checking.set(true);this.healthError.set('');this.health.set([]);this.checked.set('');
  try{
   const result=await this.api.invoke<HealthStep[]>('usb_health',{target:this.healthTarget()||null});
   if(!this.disposed){this.health.set(result);this.checked.set(new Date().toLocaleTimeString('vi-VN'));void this.sample();}
  }catch(e){if(!this.disposed)this.healthError.set(String(e));}finally{this.checking.set(false);}
 }
 readonly rows=computed(()=>{
  const q=this.filter().trim().toLowerCase();
  return (this.snapshot()?.endpoints??[]).filter(e=>(e.state==='LISTEN')===this.listeners() &&
   (!this.appFilter()||e.app===this.appFilter()) && (!q || [e.process,e.app,e.path,e.evidence,String(e.pid),e.local,e.remote??'',e.state].some(v=>v.toLowerCase().includes(q))));
 });
 private loading=false;
 private disposed=false;
 private timer:ReturnType<typeof setInterval>|undefined;
 private generation=0;
 ngOnInit(){void this.loadStability();this.reportTimer=setInterval(()=>void this.loadStability(),60000);void this.sample();this.timer=setInterval(()=>void this.sample(),2000);}
 ngOnDestroy(){this.disposed=true;clearInterval(this.reportTimer);clearInterval(this.timer);}
 togglePause(){
  this.generation++;this.paused.update(value=>!value);
  if(!this.paused()){this.histories.set(new Map());void this.sample();}
 }
 setTab(listeners:boolean){this.listeners.set(listeners);this.limit.set(50);}
 setFilter(q:string){this.filter.set(q);this.limit.set(50);}
 async sample(){
  if(this.loading||this.paused())return;
  this.loading=true;
  const generation=this.generation;
  try{
   const data=await this.api.invoke<Snapshot>('network_monitor');
   if(this.disposed||generation!==this.generation)return;
   const now=performance.now(), previous=this.histories(), next=new Map<string,History>();
   for(const a of data.interfaces){
    const old=previous.get(a.id);let points:Rate[]=[];
    if(old && now>old.time && now-old.time<10000){
     const down=BigInt(a.received)-BigInt(old.sample.received),up=BigInt(a.sent)-BigInt(old.sample.sent);
     if(down>=0n && up>=0n){
      const seconds=(now-old.time)/1000;
      points=[...old.points.slice(-29),{down:Number(down)/seconds,up:Number(up)/seconds}];
     }
    }
    next.set(a.id,{sample:a,time:now,points});
   }
   this.histories.set(next);
   if(!next.has(this.adapterId())&&!data.reports[this.adapterId()])this.adapterId.set(data.interfaces[0]?.id??Object.keys(data.reports)[0]??'');
   const target=data.targets.includes(this.healthTarget())?this.healthTarget():(data.targets[0]??'');
   if(target!==this.healthTarget())this.setHealthTarget(target);
   this.snapshot.set(data);this.error.set('');this.updated.set(new Date().toLocaleTimeString('vi-VN'));
  }catch(e){if(!this.disposed && generation===this.generation)this.error.set(String(e));}
  finally{this.loading=false;}
 }
 bytes(value:number|string|undefined){
  if(value===undefined)return '—';
  const n=Number(value),units=['B','KiB','MiB','GiB','TiB','PiB'];
  const i=Math.min(units.length-1,Math.max(0,Math.floor(Math.log(Math.max(n,1))/Math.log(1024))));
  return (n/1024**i).toLocaleString('vi-VN',{maximumFractionDigits:1})+' '+units[i];
 }
}
