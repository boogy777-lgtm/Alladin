import type {Bar, Card, Progress} from "./contract.js";
import {utc} from "./format.js";

type Indicator = "ema3" | "ema9";
const indicators: Indicator[] = ["ema3","ema9"];
const windows = [8, 16, 24, 32, 43];
type Focus = {start:number; selected:number; zoom:number; ema3:boolean; ema9:boolean; end:number};
const views = new Map<string,Focus>();
const clamp = (n:number,max:number) => Math.min(max,Math.max(0,n));
const rub = (p:number) => (p/1e6).toFixed(6).replace(/(\.\d\d)0000$/, "$1").replace(".",",");
const ema = (p:number|null) => p===null ? "Прогрев" : (p/1e12).toLocaleString("ru-RU",{minimumFractionDigits:2,maximumFractionDigits:6});
const time = (end:number) => new Date(end*1000).toISOString().slice(11,16);

// Размеры по горизонтали в координатах SVG. Сдвиг задаётся в целых свечах.
const width = 300;
const plotWidth = 246;
const height = 220;

function draw(bars:Bar[], state:Focus, contact:number, zone:number[], limits:number[], news:number[]) {
  const count = bars.length;
  const step = plotWidth/count;
  const x = (i:number) => (i+.5)*step;
  const contactVisible = contact>=0 && contact<count;
  const prices = bars.flatMap(b=>b.ohlc);
  if (contact<count) prices.push(...zone, ...limits);
  for (const id of indicators) if (state[id]) {
    for (const b of bars) if (b[id]!==null) prices.push(b[id]/1e6);
  }
  const hi = Math.max(...prices), lo = Math.min(...prices);
  const range = Math.max(hi-lo,10_000);
  const y = (price:number) => 26+(hi-price)/range*(height-64);
  const selected = state.selected-state.start;
  const portion = (i:number) => i>0 && bars[i].end-bars[i-1].end!==300;
  const split = Math.max(0,contact+1)*step;
  const barWidth = Math.min(16,step*.6);
  let svg = "";
  if (contact<count-1) svg+=`<rect x="${split}" width="${plotWidth-split}" height="${height-20}" fill="#91bdf8" opacity=".10"/>`;
  if (contact<count) {
    svg+=`<rect x="0" y="${y(zone[1])}" width="${plotWidth}" height="${Math.max(2,y(zone[0])-y(zone[1]))}" fill="var(--lime)" opacity=".32"/>`;
    for (const p of limits) svg+=`<path d="M0 ${y(p)}H${plotWidth}" stroke="var(--gold)" stroke-dasharray="2 4"/>`;
  }
  for (let i=0;i<5;i++) {
    const p = hi-i*range/4;
    svg+=`<path d="M0 ${y(p)}H${plotWidth}" stroke="var(--line)"/>
      <text x="298" y="${y(p)+4}" text-anchor="end">${(p/1e6).toFixed(2).replace(".",",")}</text>`;
  }
  if (contactVisible) svg+=`<path d="M${x(contact)} 17V${height-20}" stroke="var(--lime)" stroke-dasharray="4 4"/>
    <text class="mark" x="${Math.min(plotWidth-25,Math.max(25,x(contact)))}" y="12" text-anchor="middle">Контакт</text>`;
  for (const [i,b] of bars.entries()) {
    const [o,h,l,c] = b.ohlc;
    const color = c<o ? "var(--salmon)" : c>o ? "var(--lime)" : "var(--text)";
    if (portion(i)) svg+=`<path d="M${i*step} 16V194" stroke="var(--muted)" stroke-dasharray="1 3"/>`;
    svg+=`<path d="M${x(i)} ${y(h)}V${y(l)}" stroke="${color}" stroke-width="1.25"/>
      <rect x="${x(i)-barWidth/2}" y="${y(Math.max(o,c))}" width="${barWidth}" height="${Math.max(1.7,Math.abs(y(o)-y(c)))}" rx=".7" fill="${color}"/>`;
    if (news.some(t=>t>b.end-300 && t<=b.end)) svg+=`<circle cx="${x(i)}" cy="195" r="3" fill="var(--gold)"/>`;
  }
  for (const id of indicators) if (state[id]) {
    let path="";
    bars.forEach((b,i)=>{
      if (b[id]!==null) path+=(i===0||portion(i)||bars[i-1][id]===null ? "M" : "L")+x(i)+" "+y(b[id]/1e6);
    });
    if (path) svg+=`<path d="${path}" fill="none" stroke="var(--${id})" stroke-width="1.65" stroke-linejoin="round"/>`;
  }
  svg+=`<rect x="${selected*step}" y="17" width="${step}" height="174" rx="3" fill="var(--text)" fill-opacity=".08" stroke="var(--text)" stroke-opacity=".45"/>
    <circle cx="${x(selected)}" cy="${y(bars[selected].ohlc[3])}" r="3.5" stroke="var(--bg)" fill="var(--text)"/>`;
  const indices = count<4 ? [0] : [0,Math.floor(count/2),count-1];
  for (const i of indices) svg+=`<text x="${Math.max(20,Math.min(x(i),plotWidth-20))}" y="215" text-anchor="middle">${time(bars[i].end)}</text>`;
  return svg;
}

export function plot(root:HTMLElement, card:Card, progress:Progress, news:number[], events:string) {
  const m = card.market;
  const first = m.bars.length-1;
  const all = [...m.bars,...progress.after];
  const end = all.length-1;
  if (first<0) {
    root.innerHTML = '<p>Нет закрытых свечей.</p>'+events;
    return;
  }
  const preferred = end===first ? 1 : 2;
  const state = views.get(card.id) ?? {start:0,selected:first,zoom:preferred,ema3:true,ema9:true,end:-1};
  if (state.end!==end) {
    state.end = end;
    state.selected = first;
    state.zoom = preferred;
    state.start = Math.max(0,all.length-windows[state.zoom]);
  }
  views.set(card.id,state);
  if (views.size>12) views.delete(views.keys().next().value!);

  root.innerHTML = `<section class="panel price-plot">
    <div class="readout" aria-live="polite"></div>
    <div class="averages">
      <button data-ema="ema3">EMA 3 <b></b></button>
      <button data-ema="ema9">EMA 9 <b></b></button>
    </div>
    <svg viewBox="0 0 ${width} ${height}" role="img" aria-label="Свечи M5, рубли. Для выбора свечи нажмите на график или используйте стрелки" tabindex="0"></svg>
    <div class="plot-caption">${news.length?'<span>● Новость</span>':""}${end>first ? "<span>Заливка — после решения</span>" : ""}<span>UTC</span></div>
    <div class="plot-nav">
      <button data-move="prev" aria-label="Предыдущая свеча">‹</button>
      <button data-move="next" aria-label="Следующая свеча">›</button>
      <button data-move="contact">Контакт</button>
      <button data-move="out" aria-label="Отдалить">−</button>
      <button data-move="in" aria-label="Приблизить">+</button>
    </div>
    <p class="hint">Нажмите на свечу для просмотра цен в рублях. Проведите по графику, чтобы сдвинуть его.</p>
    <div class="chart-levels">
      <p>Поддержка <b>${m.zone.map(rub).join(" – ")} ₽</b></p>
      <p>Границы <b>${m.boundaries.map(rub).join(" / ")} ₽</b></p>
      <p class="hint">Пунктирные линии совпадают в этом масштабе. ${end===first ?
        "Ориентир от цены контакта. Отсчёт начнётся с открытия следующей свечи." :
        "Отсчёт от открытия первой свечи после контакта."}</p>
    </div>
  </section>${events}`;

  const svg = root.querySelector("svg")!;
  const readout = root.querySelector(".readout")!;
  const count = () => Math.min(windows[state.zoom],all.length);
  const buttons = root.querySelectorAll<HTMLButtonElement>("[data-move]");
  const toggles = root.querySelectorAll<HTMLButtonElement>("[data-ema]");
  function update() {
    const size = count();
    state.start = clamp(state.start,all.length-size);
    const b = all[state.selected];
    const label = state.selected===first ? "Контакт" : state.selected<first ? "До решения" : "После решения";
    readout.innerHTML = `<p><b>${label}</b> · ${utc(b.end)}</p>
      <div>${["Открытие","Макс.","Мин.","Закрытие"].map((item,i)=>
        `<span>${item}<b>${rub(b.ohlc[i])}</b></span>`).join("")}</div>`;
    for (const button of toggles) {
      const key = button.dataset.ema as Indicator;
      button.setAttribute("aria-pressed",String(state[key]));
      button.querySelector("b")!.textContent=ema(b[key]);
    }
    const disabled:Record<string,boolean> = {
      prev:state.selected===0,next:state.selected===end,in:state.zoom===0||size<=windows[0],out:size===all.length,
    };
    for (const button of buttons) button.disabled=!!disabled[button.dataset.move!];
    svg.innerHTML = draw(all.slice(state.start,state.start+size), state, first-state.start,m.zone,m.boundaries,news);
  }
  function move(action:string) {
    if (action==="prev" || action==="next") state.selected=clamp(state.selected+(action==="prev"?-1:1),end);
    else {
      if (action==="contact") state.selected=first;
      else state.zoom=clamp(state.zoom+(action==="in"?-1:1),windows.length-1);
      state.start=state.selected-Math.floor(count()/2);
    }
    state.start = Math.min(state.selected,Math.max(state.start,state.selected-count()+1));
    update();
  }
  for (const button of buttons) button.onclick=()=>move(button.dataset.move!);
  for (const button of toggles) button.onclick=()=>{
    const key = button.dataset.ema as Indicator;
    state[key]=!state[key]; update();
  };
  svg.onkeydown=e=>{
    if (e.key==="ArrowLeft" || e.key==="ArrowRight") {
      e.preventDefault(); move(e.key==="ArrowLeft"?"prev":"next");
    }
  };
  let drag:{x:number;start:number;selected:number;step:number}|undefined;
  svg.onpointerdown=e=>{
    if (!e.isPrimary) return;
    svg.setPointerCapture(e.pointerId);
    drag={x:e.clientX,start:state.start,selected:state.selected,step:svg.getBoundingClientRect().width*plotWidth/width/count()};
  };
  svg.onpointermove=e=>{
    if (!drag || !e.isPrimary) return;
    const start=clamp(drag.start+Math.round((drag.x-e.clientX)/drag.step),all.length-count());
    if (start===state.start) return;
    state.start=start;
    state.selected=drag.selected+start-drag.start;
    update();
  };
  svg.onpointerup=e=>{
    if (!drag || !e.isPrimary) return;
    if (Math.abs(e.clientX-drag.x)<5) {
      const index=Math.floor((e.clientX-svg.getBoundingClientRect().left)/drag.step);
      state.selected=state.start+clamp(index,count()-1); update();
    }
    drag=undefined;
  };
  svg.onpointercancel=()=>{drag=undefined;};
  update();
}
