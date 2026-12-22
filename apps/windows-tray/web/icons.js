// Icons cross the native authenticated bridge; URLs and credentials never enter markup.
export class IconCache {
  constructor(api, changed, capacity=48) { this.api=api; this.changed=changed; this.capacity=capacity; this.entries=new Map(); this.pending=new Set(); this.failed=new Set(); this.epoch=0; }
  stateChanged() { this.epoch++; this.failed.clear(); }
  get(id) {
    if(!/^[a-f0-9]{16}$/.test(id ?? '')) return null;
    if(this.entries.has(id)) { const url=this.entries.get(id); this.entries.delete(id); this.entries.set(id,url); return url; }
    if(!this.pending.has(id) && !this.failed.has(id)) {
      const epoch=this.epoch;
      this.pending.add(id);
      this.api.request('icon',{icon_id:id}).then(bytes=>{
        if(!Array.isArray(bytes) || !bytes.length || bytes.length>49152) throw Error('Invalid icon');
        const url=URL.createObjectURL(new Blob([new Uint8Array(bytes)],{type:'image/png'}));
        this.entries.set(id,url);
        while(this.entries.size>this.capacity) { const key=this.entries.keys().next().value; URL.revokeObjectURL(this.entries.get(key)); this.entries.delete(key); }
        this.changed(id,url);
      }).catch(()=>{ if(epoch===this.epoch) this.failed.add(id); }).finally(()=>this.pending.delete(id));
    }
    return null;
  }
  clear() { for(const url of this.entries.values()) URL.revokeObjectURL(url); this.entries.clear(); }
}
