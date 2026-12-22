// Explicitly fake inventory and measurements. Never opens an audio endpoint.
export function fixture() {
  const stats = {
    codec:'L24',sample_rate:48000,channels:2,path:'fake',direct:null,media_port:47311,
    delay_ms:42,ceiling_ms:500,capture_ms:4,network_ms:6,buffer_ms:26,output_ms:6,
    jitter_ms:1.4,jitter_history_ms:[1,1.1,0.7,1.8,1.2,1.4,0.8,1.1,2.1,1.4,0.7,1.2],
    packets_sent:18240,packets_lost:0,packets_late:0,dropouts:0,concealed_frames:0,
    drift_ppm:-8.2,silence_corrections:1,quiet_corrections:0,forced_corrections:0,
    resampling:false,bit_exact:true,fallback_gap_ms:null,
    events:[{time_ms:1200,message:'Peer connected through the tailnet.'},{time_ms:2400,message:'Safety buffer tightened during silence.'}]
  };
  return {
    revision:7,this_machine_id:'pc',
    machines:[
      {id:'pc',name:'Desk PC',platform:'windows',address:'100.64.0.1',online:true,connected:true,is_self:true,user_id:'fake-user',mac_address:null,link:'local'},
      {id:'mac',name:'Mac mini',platform:'macos',address:'100.64.0.2',online:true,connected:true,is_self:false,user_id:'fake-user',mac_address:null,link:'tailnet'},
    ],
    apps:[
      {machine_id:'mac',id:'music',name:'Music',category:'music',profile:'listen',volume:0.8,muted:false,private:false,is_playing:true,level_left:0.52,level_right:0.47},
      {machine_id:'mac',id:'browser',name:'Safari',category:'browser',profile:'watch',volume:0.6,muted:false,private:false,is_playing:true,level_left:0.18,level_right:0.21},
      {machine_id:'pc',id:'game',name:'Steam',category:'game',profile:'live',volume:0.7,muted:false,private:false,is_playing:true,level_left:0.33,level_right:0.3},
      {machine_id:'mac',id:'call',name:'Discord',category:'call',profile:'live',volume:0.9,muted:false,private:true,is_playing:true,level_left:0.2,level_right:0.2},
      {machine_id:'pc',id:'feishin',name:'Feishin',category:'music',profile:'listen',volume:0.75,muted:false,private:false,is_playing:true,level_left:0.47,level_right:0.43},
      {machine_id:'pc',id:'chrome',name:'Chrome',category:'browser',profile:'watch',volume:0.6,muted:false,private:false,is_playing:true,level_left:0.16,level_right:0.19},
    ],
    outputs:[
      {machine_id:'pc',id:'speakers',name:'Desk speakers',is_default:true,is_virtual:false,sample_rate:48000,level_left:0.42,level_right:0.4},
      {machine_id:'mac',id:'airpods',name:'AirPods Pro',is_default:false,is_virtual:false,sample_rate:48000,level_left:0,level_right:0},
      {machine_id:'mac',id:'headphones',name:'Headphones',is_default:true,is_virtual:false,sample_rate:48000,level_left:0.52,level_right:0.47},
    ],
    routes:[
      {id:'music-to-pc',source_machine_id:'mac',app_id:'music',destination_machine_id:'pc',output_id:'speakers',profile:'listen',state:'active',effective_machine_id:'pc',effective_output_id:'speakers',stats:{...stats,delay_ms:143,direct:true,network_ms:3},problems:[]},
      {id:'steam-to-mac',source_machine_id:'pc',app_id:'game',destination_machine_id:'mac',output_id:'headphones',profile:'live',state:'active',effective_machine_id:'mac',effective_output_id:'headphones',stats:{...stats,delay_ms:18,buffer_ms:5,direct:true,network_ms:3},problems:[]},
    ],
    rules:{profile_by_app:true,fallback_home:true,wake:true,feedback_guard:true,ducking:false,follow_me:false},
    settings:{enabled:true},problems:[]
  };
}
