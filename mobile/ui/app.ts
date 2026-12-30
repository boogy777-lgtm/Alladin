import {deskQueue} from "./requests.js";
import {icon, overview, start, journal, clock} from "./overview.js";
import {chart, explain, fact} from "./detail.js";
import {portfolio} from "./portfolio.js";
import {utc} from "./format.js";
import type {Key, Request, Side, View} from "./contract.js";

type BackListener = {unregister:()=>Promise<void>};
declare const __TAURI__: {
  core:{invoke:(cmd:string,args:object)=>Promise<unknown>};
  app?:{onBackButtonPress:(back:()=>void)=>Promise<BackListener>};
};

const el = (id:string) => document.getElementById(id)!;
const notice = el("notice"), screen = el("screen"), sync = el("sync") as HTMLButtonElement;
const tabs = {overview:"Обзор", chart:"График", portfolio:"Портфель", journal:"Журнал"};
const titles = {...tabs, forecast:"Прогноз и события", fact:"Сверка с фактом", legacy:"Примеры"};
type Page = keyof typeof titles;
type Location = {page:Page; id?:string; y:number; viewed?:string; selection?:Side; folds?:number[]; nested?:boolean};

const initial:Location = {page:"overview", y:0};
let route = initial;
let live:View = {card:null, progress:null, choice:null, entries:[]};
let archived:View | null = null;
let pending:Request | null = null;
let selected:Side = "hold";
let issue = "";
const current = () => route.id ? archived?.card?.id === route.id ? archived : null : live;
const queue = deskQueue((cmd,args) => __TAURI__.core.invoke(cmd,args), receive, text => {
  issue = text + (current()?.card ? " Показан сохранённый расчёт." : "");
  if (!screen.hasChildNodes()) render();
}, busy);

function busy(request:Request|null) {
  // При отмене или сбое восстанавливаем поля из показанного результата.
  if (!request && pending?.op === "select" && !route.id && live.card && el("lots")) {
    (el("lots") as HTMLInputElement).value = String(live.card.lots);
    (el("instrument") as HTMLSelectElement).value = live.card.key;
  }
  pending = request;
  if (request) issue = "";
  const stop = !!pending;
  const message = {
    open:"Открываем расчёт…", read:"Открываем запись…", refresh:"Проверяем историю…",
    apply:"Пересчитываем портфель…", advance:"Обновляем учебный срез…",
    restart:"Возвращаемся к началу примера…", save:"Записываем решение…",
    select:request?.op === "select" && request.key === "SIM.A"
      ? "SIM.A · Подготовка 96 эпизодов. Первый расчёт займёт некоторое время…"
      : "SIM.B · Подготовка учебного примера…",
  };
  sync.innerHTML = icon(stop ? "stop" : "sync");
  sync.setAttribute("aria-label", stop ? "Отменить" : "Обновить");
  sync.disabled = false;
  notice.textContent = request ? message[request.op] : issue;
  notice.classList.toggle("running",stop);
  screen.querySelectorAll<HTMLButtonElement>("[data-op], .ledger button[type=submit]").forEach(b => b.disabled = stop);
}

function receive(view:View, req:Request) {
  const prior = current();
  if (req.op === "read" || req.op === "advance") {
    if (view.card?.id !== req.id) return;
    if (req.op === "read" || archived?.card?.id === req.id) archived = view;
    live.entries = view.entries;
    if (live.card?.id === req.id) live = view;
    // «Назад» мог сработать до окончания команды. Обновляется исходная
    // запись, а активный цикл того же инструмента снова запрашиваем у Rust.
    if (req.op === "advance" && live.card?.id !== req.id) queue.send({op:"open"});
    if (route.id !== req.id && live.card?.id !== req.id) return;
  } else {
    live = view;
  }
  if (route.id && current() !== view) {
    // Восстановление активного расчёта не заменяет историческую публикацию.
    if (req.op === "open" && !current()) queue.send({op:"read",id:route.id});
    return;
  }
  if (req.op === "refresh")
    issue = prior?.card?.id === view.card?.id ? "Новых данных нет" : "Расчёт обновлён";
  if (prior?.card?.id !== view.card?.id || req.op === "save") selected = view.choice ?? "hold";
  if (req.op === "apply" || req.op === "restart") {
    navigate(initial);
    return;
  }
  // Пустая дельта не сбрасывает фокус, выбранную свечу или ввод в форме.
  if (!screen.hasChildNodes() || prior?.card?.id !== view.card?.id ||
      prior?.progress?.stage !== view.progress?.stage || prior?.choice !== view.choice ||
      req.op === "read" || route.page === "journal") {
    render();
    if (req.op === "read") scrollTo(0,route.y);
    if (req.op === "select" || req.op === "save" || req.op === "advance") scrollTo(0,0);
  }

}

function render() {
  const {page, id} = route;
  const v = current();
  const c = v?.card, p = v?.progress;
  const old = page === "legacy";
  el("legacy").hidden = !old;
  document.dispatchEvent(new Event("alladin-screen"));
  sync.hidden = old;
  notice.hidden = old;
  screen.hidden = old;
  const tab = page === "chart" || page === "portfolio" ? page :
    id || page === "journal" ? "journal" : "overview";
  el("tabs").innerHTML = (Object.keys(tabs) as (keyof typeof tabs)[]).map(k =>
    `<button data-tab="${k}" ${tab === k ? 'aria-current="page"' : ""}
      ${!live.card && (k === "chart" || k === "portfolio") ? "disabled" : ""}>
      ${icon(k)}${tabs[k]}</button>`).join("");
  if (old) return;
  const title = page === "overview" && id ? "Запись журнала" : titles[page];
  const head = `<div class="page-head"><button class="icon" aria-label="Назад" data-back>${icon("back")}</button>
    <h1>${title}</h1></div>`;
  if (page === "journal") {
    screen.innerHTML = head + journal(live.entries);
    return;
  }
  if (!c || !p) {
    screen.innerHTML = id ? head : start();
    return;
  }
  const header = page === "overview" && !id ? "" :
    `${head}<p class="snapshot">${id ? "Архив · " : ""}${c.key} · M5 · Срез № ${c.market.batch}<br>${utc(c.market.decision)}</p>`;
  screen.innerHTML = header + '<div id="content"></div>';
  const content = el("content");
  switch(page) {
    case "overview":
      content.innerHTML = overview(c,p,selected,v.choice,!!id);
      if (!id) {
        const input = el("lots") as HTMLInputElement;
        const instrument = el("instrument") as HTMLSelectElement;
        const submit = () => {
          if (!input.reportValidity()) return;
          if (!pending && instrument.value === c.key && input.valueAsNumber === c.lots) return;
          queue.send({op:"select",key:instrument.value as Key,lots:input.valueAsNumber});
        };
        el("target").onsubmit = e => { e.preventDefault(); input.blur(); submit(); };
        input.onchange = instrument.onchange = submit;
        content.querySelectorAll<HTMLButtonElement>("[data-step]").forEach(btn =>
          btn.onclick = () => { input.stepUp(Number(btn.dataset.step)); submit(); });
      }
      break;
    case "portfolio":
      portfolio(content,c,settings => {
        if (!id && !pending) queue.send({op:"apply",id:c.id,lots:c.lots,settings});
      },!!id);
      break;
    case "chart": chart(content,c,p); break;
    case "forecast": explain(content,c); break;
    case "fact":
      fact(content,c,p,v.choice);
      content.insertAdjacentHTML("beforeend",clock(p,v.choice,!!id));
      break;
  }
  if (pending) busy(pending);
}

history.scrollRestoration = "manual";
history.replaceState(route,"");
// Android WebView может не учитывать pushState в canGoBack(). Внутренние
// экраны используют тот же history.back(), что и стрелка в заголовке.
let back:Promise<BackListener>|undefined;
function androidBack(nested:boolean) {
  if (!__TAURI__.app?.onBackButtonPress) return;
  if (nested && !back) {
    const listener = __TAURI__.app.onBackButtonPress(() => {
      if (back === listener && route.nested) history.back();
    });
    back = listener;
    listener.catch(error => {
      if (back === listener) back = undefined;
      console.error(error);
    });
  } else if (!nested && back) {
    void back.then(handler => handler.unregister()).catch(console.error);
    back = undefined;
  }
}
function navigate(next:Location) {
  const folds = Array.from(screen.querySelectorAll("details"),(d,i) => d.open ? i : -1).filter(i => i >= 0);
  history.replaceState({...route,y:scrollY,viewed:current()?.card?.id,selection:selected,folds},"");
  const child = {...next,nested:true};
  history.pushState(child,"");
  restore(child);
}
function restore(next:Location) {
  if (pending?.op === "read") queue.cancel();
  const prior = current()?.card?.id;
  route = next;
  androidBack(!!next.nested);
  if (next.id && !current()) queue.send({op:"read",id:next.id});
  const c = current()?.card;
  if (c && c.id === next.viewed && next.selection) selected = next.selection;
  else if (c?.id !== prior) selected = current()?.choice ?? "hold";
  render();
  if (c && c.id === next.viewed)
    screen.querySelectorAll("details").forEach((d,i) => d.open = !!next.folds?.includes(i));
  scrollTo(0,next.y);
}
window.addEventListener("popstate",e => restore(e.state ?? initial));
document.addEventListener("click",event => {
  const button = (event.target as Element).closest("button");
  if (!button) return;
  const d = button.dataset;
  if ("back" in d) return history.back();
  if (d.tab) {
    const id = d.tab === "chart" || d.tab === "portfolio" ? route.id : undefined;
    if (d.tab !== route.page || id !== route.id) navigate({page:d.tab as Page,id,y:0});
    return;
  }
  if (d.page) return navigate({page:d.page as Page,id:route.id,y:0});
  if (d.id) {
    // Пока запись была закрыта, для её попытки мог появиться новый факт.
    archived = null;
    return navigate({page:"overview",id:d.id,y:0});
  }
  if (d.sample) return queue.send({op:"select",key:d.sample as Key,lots:2});
  const v = current();
  if (!v?.card) return;
  const {id} = v.card;
  if (d.side) {
    selected = d.side as Side;
    render();
    screen.querySelector<HTMLButtonElement>('[data-side="'+selected+'"]')?.focus({preventScroll:true});
  }
  if (pending) return;
  if (d.op === "save" && !route.id && !v.choice && !v.progress?.stage) {
    const input = el("lots") as HTMLInputElement;
    if (input.reportValidity() && input.valueAsNumber === v.card.lots &&
      (el("instrument") as HTMLSelectElement).value === v.card.key)
      queue.send({op:"save",id,choice:selected});
  }
  if (d.op === "advance" || d.op === "restart") queue.send({op:d.op,id});
});

sync.onclick = () => {
  if (pending) {
    queue.cancel();
    issue = "Обновление отменено";
    sync.disabled = true;
  } else if (route.id) queue.send({op:"read",id:route.id});
  else queue.send({op:live.card ? "refresh" : "open"});
};
document.addEventListener("visibilitychange",() => queue.visible(!document.hidden));
window.addEventListener("pagehide",() => queue.visible(false));
window.addEventListener("pageshow",() => queue.visible(!document.hidden));
queue.visible(!document.hidden);
