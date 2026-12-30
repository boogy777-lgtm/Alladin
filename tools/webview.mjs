// Проверка своего debug APK в одноразовом эмуляторе CI. Node 22, без npm-зависимостей.
import {execFileSync} from "node:child_process";
import {writeFileSync} from "node:fs";
import {setTimeout as delay} from "node:timers/promises";
import assert from "node:assert/strict";

const app="ru.alladin.demo";
const adb=(...args)=>execFileSync("adb",args,{timeout:15000}).toString().trim();
const shot=async name=>{
  // На программном GPU отрисовка Android отстаёт от обновления DOM.
  if(name!=="failure") {
    await evaluate("new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(true))))");
    await delay(3500);
  }
  writeFileSync("screens/"+name+".png",execFileSync("adb",["exec-out","screencap","-p"],{maxBuffer:12e6}));
  console.log("screenshot",name);
};
async function until(test,description,seconds=60) {
  const end=Date.now()+seconds*1000;
  do {
    const value=await test();
    if(value) return value;
    await delay(200);
  } while(Date.now()<end);
  throw Error("Нет результата — "+description);
}

let socket;
async function launch() {
  adb("shell","am","start","-W","-n",app+"/.MainActivity");
  const pid=await until(()=>{
    try {return adb("shell","pidof","-s",app);} catch {return null;}
  },"PID приложения");
  adb("forward","tcp:9222","localabstract:webview_devtools_remote_"+pid);
  // При холодном старте DevTools может анонсировать вкладку до замены
  // начального документа. Повторяем только подключение, не команды приложения.
  await until(async()=>{
    let endpoint;
    try {
      const tabs=await (await fetch("http://127.0.0.1:9222/json/list")).json();
      endpoint=tabs.find(t=>t.type==="page" && t.url && t.url!=="about:blank")?.webSocketDebuggerUrl;
    } catch {return false;}
    if(!endpoint) return false;
    const url=new URL(endpoint);
    url.host="127.0.0.1:9222";
    socket=new WebSocket(url);
    try {
      await new Promise((ok,fail)=>{socket.onopen=ok;socket.onerror=fail;});
      if(await evaluate('document.readyState==="complete" && !!document.querySelector("#screen") && !!window.__TAURI__?.core')) return true;
    } catch(e) {
      console.warn("Ожидание документа WebView",String(e));
    }
    socket.close();
    return false;
  },"готовый документ WebView");
}
let seq=0;
function evaluate(expression) {
  return new Promise((resolve,reject)=>{
    if(socket.readyState!==WebSocket.OPEN) return reject(Error("Нет связи с WebView"));
    const id=++seq;
    socket.onclose=socket.onerror=()=>reject(Error("WebView закрылась во время проверки"));
    socket.onmessage=({data})=>{
      const r=JSON.parse(data);
      if(r.id!==id)return;
      if(r.error || r.result.exceptionDetails) reject(Error(JSON.stringify(r)));
      else resolve(r.result.result.value);
    };
    socket.send(JSON.stringify({id,method:"Runtime.evaluate",params:{expression,awaitPromise:true,returnByValue:true}}));
  });
}
const visible=selector=>until(()=>evaluate(`!!document.querySelector('${selector}')`),selector,90);
const ready=()=>visible('#sync[aria-label="Обновить"]');
const click=async selector=>{
  await visible(selector);
  await evaluate(`(()=>{
    const item=document.querySelector('${selector}');
    item.scrollIntoView({block:"center"});
    const {x,y,width,height}=item.getBoundingClientRect();
    if(item.disabled || !item.contains(document.elementFromPoint(x+width/2,y+height/2)))
      throw Error("Кнопка недоступна на экране — "+item.textContent.trim());
    item.click();
  })()`);
};
const open=async()=>{
  await ready();
  return evaluate('window.__TAURI__.core.invoke("desk",{request:{op:"open"}})');
};

try {
  await launch();
  await visible('[data-sample="SIM.A"]');
  await shot("01-start");
  await click('[data-sample="SIM.A"]');
  await visible('.comparison');
  const first=await open();
  assert.equal(first.card.cases.length,96);
  assert(first.card.market.targets.every(t=>t.published));
  assert.equal(first.progress.after.length,0);
  assert.equal(first.card.options[1].es,"6015");
  assert.match(await evaluate('document.querySelector(\'[data-side="long"]\').textContent'),/60,15/);
  await shot("02-overview");
  await click('[data-side="long"]');
  const refresh=await evaluate(`(async()=>{
    const sync=document.querySelector("#sync");
    const start=performance.now();
    sync.click();
    await new Promise(resolve=>new MutationObserver((changes,observer)=>{
      if(sync.getAttribute("aria-label")==="Обновить") {
        observer.disconnect();
        resolve();
      }
    }).observe(sync,{attributes:true}));
    const checked=performance.now();
    const notice=document.querySelector("#notice").textContent;
    if(notice!=="Новых данных нет") throw Error("Обновление не прошло: "+notice);
    return checked-start;
  })()`);
  // Важен именно переход по касанию. Программный click без активации
  // пользователя иначе обрабатывается в истории навигации WebView.
  const tap=await evaluate(`(()=>{
    const tab=document.querySelector('[data-tab="chart"]');
    const rect=tab.getBoundingClientRect();
    tab.addEventListener("click",event=>{
      if(!event.isTrusted) return;
      const start=performance.now();
      requestAnimationFrame(()=>requestAnimationFrame(()=>window.chartMs=performance.now()-start));
    },{once:true});
    return [Math.round((rect.x+rect.width/2)*devicePixelRatio),
      Math.round((screen.height-innerHeight+rect.y+rect.height/2)*devicePixelRatio)];
  })()`);
  console.log("Android tap",tap);
  adb("shell","input","tap",...tap.map(String));
  await visible(".price-plot svg");
  const chart=await until(()=>evaluate("window.chartMs"),"касание вкладки График");
  console.log("WebView ms",{refresh,chart});
  await shot("03-chart");
  console.log("Before KEYCODE_BACK",await evaluate("[history.length,history.state?.nested,document.visibilityState]"));
  adb("shell","input","keyevent","4");
  await visible('[data-side="long"][aria-pressed="true"]');
  console.log("Android KEYCODE_BACK → Long OK");
  await click('[data-op="save"]');
  await visible(".receipt");
  await shot("04-saved");
  console.log("force-stop and reopen");
  socket.close();
  adb("shell","am","force-stop",app);
  const reopen=performance.now();
  await launch();
  await visible(".receipt");
  console.log("adb start → saved choice visible in DOM, ms",performance.now()-reopen);
  const resumed=await open();
  assert.equal(await evaluate('document.querySelector("#notice").textContent'),"Новых данных нет");
  assert.deepEqual(resumed.card,first.card);
  assert.equal(resumed.choice,"long");
  await click('[data-tab="portfolio"]');
  await shot("05-portfolio");
  await click('[data-tab="journal"]');
  await shot("06-journal");
  await click(".entry");
  await visible(".comparison");
  await ready();
  await click('[data-page="forecast"]');
  await shot("07-forecast");
  await click("#screen [data-back]");
  await visible(".comparison");
  await click('[data-page="fact"]');
  for(let stage=1;stage<=3;stage++){
    await click('[data-op="advance"]');
    const v=await open();
    assert.deepEqual(v.card,first.card);
    assert.equal(v.progress.stage,stage);
    assert.equal(v.progress.fact?.path ?? null,stage===1 ? null : "Upper");
    await shot("08-stage-"+stage);
  }
  await click('[data-tab="overview"]');
  await evaluate('document.querySelector("#instrument").value="SIM.B";document.querySelector("#instrument").dispatchEvent(new Event("change"))');
  await visible(".warning");
  const b=await open();
  assert(b.card.market.targets.every(t=>!t.published && t.reason));
  assert.equal(b.card.cases.length,3);
  assert.equal(b.card.options[1].expected,"1319");
  await shot("09-refusal");
  await click('[data-page="fact"]');
  for(let stage=1;stage<=2;stage++){
    await click('[data-op="advance"]');
    const v=await open();
    assert.deepEqual(v.card,b.card);
    assert.equal(v.progress.stage,stage);
    assert.equal(v.progress.fact?.path ?? null,stage===1 ? null : "Ambiguous");
  }
  await visible(".observed");
  assert.match(await evaluate("document.body.innerText"),/Спорный исход/);
  await evaluate(`(()=>{
    const facts=document.querySelectorAll(".observed");
    const first=facts[0].closest("section");
    first.scrollIntoView({block:"start"});
    const bar=getComputedStyle(document.body,"::before");
    if(bar.position!=="fixed" || first.querySelector("h3").getBoundingClientRect().top<parseFloat(bar.height)
      || facts[2].getBoundingClientRect().bottom>document.querySelector("#tabs").getBoundingClientRect().top)
      throw Error("Системная строка или вкладки перекрывают область сверки");
  })()`);
  await shot("10-ambiguous");
  console.log("WebView → Tauri → SQLite: 2 instruments, native Back, cold reopen, fact and correction OK");
} catch(e) {
  console.error(e);
  await shot("failure");
  if(socket?.readyState===1) console.error(await evaluate("document.body.innerText.slice(0,2000)").catch(String));
  console.error(adb("logcat","-d","-s","ActivityTaskManager:I","AndroidRuntime:E","chromium:E","Tauri:E").slice(-3800));
  throw e;
} finally {
  socket?.close();
}
