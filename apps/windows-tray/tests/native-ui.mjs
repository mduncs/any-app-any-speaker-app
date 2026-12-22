// Inspect the two actual, hidden WebView2 pages. Never opens a window or
// invokes daemon startup, audio writes, focus, show, or navigation commands.
import assert from 'node:assert/strict';
import {chromium} from 'playwright-core';
import {writeFile} from 'node:fs/promises';
const endpoint=`http://127.0.0.1:${Number(process.argv[2])}`;
const live=process.argv[3]==='live';
const browser=await chromium.connectOverCDP(endpoint,{timeout:20000});
const pages=browser.contexts().flatMap(c=>c.pages()).filter(p=>p.url().includes('index.html'));
assert.equal(pages.length,2,'Both actual surface webviews must exist');
const results=[];
for(const page of pages) {
  await page.waitForSelector(live?'.fly-grid,.strip':'[data-restart]',{state:'attached',timeout:15000});
  const result=await page.evaluate(async()=>{
    let missingToken,unknownAction,state,levels,quitError;
    const startupFailure=await window.__TAURI__.core.invoke('startup_failure');
    const service=await window.__TAURI__.core.invoke('service_status');
    try {
      state=await window.__TAURI__.core.invoke('api_request',{action:'state',body:null});
      if (state.nearby) delete state.nearby.code;
      levels=await window.__TAURI__.core.invoke('api_request',{action:'levels',body:null});
    }
    catch(error) { missingToken=String(error); }
    try { await window.__TAURI__.core.invoke('api_request',{action:'http://example.org',body:null}); }
    catch(error) { unknownAction=String(error); }
    // With isolated missing-token data, Quit must report failure and retain the surface.
    if(!state) {
      try { await window.__TAURI__.core.invoke('quit_app'); }
      catch(error) { quitError=String(error); }
    }
    return {startupFailure,service,quitError,url:location.href,title:document.title,missingToken,unknownAction,state,levels,testBridge:!!window.__TEST_INVOKE__,loading:!!document.querySelector('.loading'),body:document.body.innerText};
  });
  assert.equal(result.startupFailure,null);
  // Launched with --no-autostart: no service of the tray's own, and nothing failed.
  assert.deepEqual(result.service,{running:false,failure:null});
  assert.equal(result.title,'Any App, Any Speaker');
  assert.equal(result.testBridge,false);
  assert.equal(result.loading,false);
  if(live) {
    assert(result.state.outputs.some(o=>o.name==='Speakers (High Definition Audio Device)'));
    assert(result.state.apps.some(a=>a.id==='test:music'));
    assert(Array.isArray(result.levels.apps));
    assert(!result.body.includes('Sound service stopped'));
  } else {
    assert.match(result.missingToken,/isn't ready/);
    assert.match(result.quitError,/isn't ready/);
    assert.match(result.body,/Sound service stopped/);
    assert(!/Start sound service/.test(result.body));
  }
  assert.match(result.unknownAction,/isn't available here/);
  assert(!/not allowed|denied|forbidden/i.test(result.body),'Native capabilities and listener must work');
  results.push(result);
}
await writeFile(new URL('../test-results/native-ui.json',import.meta.url),JSON.stringify({webviews:results.length,results},null,2));
console.log(`Native bridge checked in ${results.length} hidden webviews; ${live?'real state/levels':'missing-token state'} and unknown-action refusal verified; no test adapter.`);
// Exit disconnects our CDP socket without sending Browser.close to WebView2.
process.exit(0);
