// What does a cross-origin iframe get? parent: 127.0.0.1:A, child: localhost:B
import http from "node:http"; import { chromium, firefox, webkit } from "playwright-core"
const CHILD = `<!doctype html><script type=module>
const mode=new URLSearchParams(location.search).get("sw"); let sw="-", store="-"
try{ if(mode){ await navigator.serviceWorker.register("/sw.js?h="+mode); await navigator.serviceWorker.ready
 if(!navigator.serviceWorker.controller) await new Promise(r=>{navigator.serviceWorker.addEventListener("controllerchange",r);setTimeout(r,2000)})
 if(!location.hash){ location.hash="r"; location.reload(); await new Promise(()=>{}) } sw=navigator.serviceWorker.controller?"controlled":"no" } }catch(e){sw="ERR "+e.name}
try{ const d=await navigator.storage.getDirectory(); await d.getFileHandle("x",{create:true}); store="opfs" }catch(e){store="ERR "+e.name}
let shared; try{ const m=new WebAssembly.Memory({initial:1,maximum:2,shared:true}); shared=typeof SharedArrayBuffer!=="undefined"; const w=new Worker(URL.createObjectURL(new Blob(["postMessage(1)"]))); w.postMessage(m); w.terminate() }catch(e){shared="ERR "+e.name}
parent.postMessage({coi:self.crossOriginIsolated,shared,sw,store,wgpu:!!navigator.gpu},"*")</script>`
const SW = `const h=new URL(location).searchParams.get("h");oninstall=()=>skipWaiting();onactivate=e=>e.waitUntil(clients.claim())
onfetch=e=>e.respondWith(fetch(e.request).then(r=>{const H=new Headers(r.headers);if(h==="dip")H.set("Document-Isolation-Policy","isolate-and-require-corp");else{H.set("Cross-Origin-Embedder-Policy","require-corp");H.set("Cross-Origin-Opener-Policy","same-origin")}H.set("Cross-Origin-Resource-Policy","cross-origin");return new Response(r.body,{status:r.status,headers:H})}))`
const COEP={"Cross-Origin-Embedder-Policy":"require-corp","Cross-Origin-Opener-Policy":"same-origin","Cross-Origin-Resource-Policy":"cross-origin"}
const child=http.createServer((q,s)=>{const u=new URL(q.url,"http://x");const h={"Content-Type":u.pathname==="/sw.js"?"text/javascript":"text/html","Cache-Control":"no-store"}
 const m=u.searchParams.get("h"); if(u.pathname!=="/sw.js"){ if(m==="coep")Object.assign(h,COEP); if(m==="corp")h["Cross-Origin-Resource-Policy"]="cross-origin"; if(m==="dip")h["Document-Isolation-Policy"]="isolate-and-require-corp" }
 s.writeHead(200,h);s.end(u.pathname==="/sw.js"?SW:CHILD)}).listen(0)
const parent=http.createServer((q,s)=>{const u=new URL(q.url,"http://x");s.writeHead(200,{"Content-Type":"text/html",...(u.searchParams.get("iso")?COEP:{})})
 s.end(`<!doctype html><script>onmessage=e=>{window.R=e.data}</script><iframe ${u.searchParams.get("allow")?'allow="cross-origin-isolated"':""} src="http://localhost:${child.address().port}/?${u.searchParams.get("c")||""}"></iframe>`)}).listen(0)
await new Promise(r=>setTimeout(r,100))
const cases=[["plain parent, plain child",""],["plain parent, child COEP headers","c="+encodeURIComponent("h=coep")],["plain parent, child DIP header","c="+encodeURIComponent("h=dip")],["plain parent, COEP by worker","c="+encodeURIComponent("sw=coep")],["plain parent, DIP by worker","c="+encodeURIComponent("sw=dip")],["isolated parent + allow, child COEP","iso=1&allow=1&c="+encodeURIComponent("h=coep")],["isolated parent, no allow, child COEP","iso=1&c="+encodeURIComponent("h=coep")]]
for (const [n,t] of [["chromium",chromium],["firefox",firefox],["webkit",webkit]]) { let b; try{ b=await t.launch() }catch(e){ console.log(n,"cannot launch:",e.message.split("\n")[0]); continue }
 console.log("==",n,b.version()); for(const [name,q] of cases){ const c=await b.newContext(); const p=await c.newPage(); try{ await p.goto(`http://127.0.0.1:${parent.address().port}/?${q}`); await p.waitForFunction("window.R",null,{timeout:6000}); console.log(name.padEnd(40),JSON.stringify(await p.evaluate("R"))) }catch(e){console.log(name.padEnd(40),"FAILED",e.message.split("\n")[0])} await c.close() } await b.close() }
process.exit(0)
