// A local HTTP fixture acknowledges shutdown; no daemon or audio device is started.
import assert from 'node:assert/strict';
import {createServer} from 'node:http';
import {mkdir,writeFile} from 'node:fs/promises';
import {join,resolve,relative,isAbsolute} from 'node:path';
import {randomUUID} from 'node:crypto';
import {chromium} from 'playwright-core';
import {fixture} from './fixture.mjs';

const root=resolve(process.env.CARGO_TARGET_DIR);
const data=resolve(process.env.APPDATA);
const inside=relative(root,data);
assert(inside && !inside.startsWith('..') && !isAbsolute(inside),'Use isolated APPDATA inside the test target');
const token=randomUUID();
let shutdowns=0;
const server=createServer(async(req,res)=>{
  if(req.headers.authorization!==`Bearer ${token}`) { res.writeHead(401);res.end();return; }
  if(req.url==='/v1/shutdown' && req.method==='POST') {
    let body='';for await(const chunk of req) body+=chunk;
    assert.deepEqual(JSON.parse(body),{});
    shutdowns++;
    res.writeHead(204);res.end();return;
  }
  res.writeHead(200,{'Content-Type':'application/json'});
  res.end(JSON.stringify(req.url==='/v1/levels'?{apps:[],outputs:[],routes:[]}:fixture()));
});
try {
  await new Promise((resolve,reject)=>{server.once('error',reject);server.listen(47312,'127.0.0.1',resolve);});
} catch(error) {
  if(error.code==='EADDRINUSE') {
    console.log('Native Quit fixture skipped: the local API port is already in use.');
    process.exit(77);
  }
  throw error;
}
try {
  const folder=join(data,'any-app-any-speaker');
  await mkdir(folder,{recursive:true});await writeFile(join(folder,'api-token'),token);
  const browser=await chromium.connectOverCDP(`http://127.0.0.1:${Number(process.argv[2])}`);
  const page=browser.contexts().flatMap(c=>c.pages()).find(p=>p.url().includes('index.html'));
  assert(page);
  // Successful Quit destroys the caller's webview, so its evaluation may disconnect.
  await page.evaluate(()=>window.__TAURI__.core.invoke('quit_app')).catch(()=>{});
  assert.equal(shutdowns,1,'Quit must request one authenticated clean shutdown');
  console.log('Native Quit sent authenticated POST /v1/shutdown; the fixture acknowledged without audio.');
} finally {
  await new Promise(resolve=>server.close(resolve));
}
process.exit(0);
