import type {Card, Estimate, Fact, Market, Progress, Side} from "./contract.js";
import {esc, sides, utc} from "./format.js";
import {plot} from "./plot.js";

const targets = {
  Reaction: {
    title: "Реакция у поддержки", classes: ["Отскок", "Пробой", "Истечение срока"],
    span: "12 свечей M5, включая контакт.", field: "reaction",
    codes: ["Bounce","Break","Timeout"],
  },
  Direction: {
    title: "Направление к сроку", classes: ["Вверх", "Вниз", "Без изменения"],
    span: "От открытия первой свечи после контакта до закрытия двенадцатой.", field: "direction",
    codes: ["Up","Down","Flat"],
  },
  FirstBoundary: {
    title: "Первая граница", classes: ["Верхняя", "Нижняя", "Ни одна"],
    span: "12 свечей после контакта. Отсчёт от открытия первой из них.", field: "path",
    codes: ["Upper","Lower","Timeout"],
  },
} as const;

const groups = ["Цена", "Внешний ряд", "Новость"];
const percent = (p:number) => (p * 100).toFixed(2).replace(".", ",") + " %";
const decimal = (n:number) => n.toLocaleString("ru-RU", {maximumFractionDigits:12});

function distribution(e:Estimate, observed?:Fact) {
  const {classes, field, codes} = targets[e.target];
  const outcome = observed?.[field];
  const index = codes.findIndex(c => c === outcome);
  const known = outcome === "Ambiguous" ? "Спорный исход. Обе границы достигнуты за одну свечу, порядок неизвестен."
    : classes[index] ?? "Исход не определён";
  return (observed ? `<p class="observed"><b>Факт · ${known}</b></p>` : "") +
    (e.published ? classes.map((name,i) =>
      `<div class="probability ${index === i ? "matched" : ""}">
        <span>${name}</span><meter min="0" max="1" value="${e.published![i]}" aria-label="${name}"></meter>
        <b>${percent(e.published![i])}</b>
      </div>`).join("")
    : `<p class="no-estimate"><b>Отказ от прогноза.</b> ${esc(e.reason)}</p>`);
}

function research(e:Estimate) {
  const row = (label:string, p:number[]|null) => `<div class="trial-row"><b>${label}</b>${
    p ? p.map(x=>`<span>${percent(x)}</span>`).join("") : "<span>Нет оценки</span>"}</div>`;
  return `<details class="trials"><summary>Исследовательские оценки</summary>
    <p>Порядок исходов — ${targets[e.target].classes.join(", ").toLowerCase()}.</p>
    <p class="hint">Эти смеси не используются в опубликованном прогнозе. Все результаты исключения приведены до калибровки.</p>
    ${row("Базовая частота", e.base)}
    ${e.groups.map((p,i)=>{
      const duplicate = e.duplicate_of[i];
      return row(groups[i] + (duplicate === null ? "" : ` · дубль группы «${groups[duplicate]}»`),p);
    }).join("")}
    ${e.candidates.map((mix,i)=>`<h4>${i===0 ? "Равные веса" : "Веса по надёжности"}</h4>` +
      (mix ? row("До калибровки", mix.raw) + row("Без повторных касаний", mix.without_level)
        + row("Без клина", mix.without_wedge)
        + mix.without_group.map((p,j)=>row(["Без цены","Без внешнего ряда","Без новости"][j],p)).join("")
        + row("После калибровки", mix.calibrated)
        : '<p class="hint">Не хватает входных данных или наблюдений для оценки смеси.</p>')).join("")}
    </details>`;
}

type Factor = {quality:string;known:number|null};
type News = {id:string;rev:number;published:number;received:number;actual:number|null;expected:number|null;surprise:number|null};
type Context = {
  profile:{source:string;external:string}; version:string; cut:number;
  r05:Factor; r06:Factor; r07:Factor; r08:Factor; r09:Factor & {value:News[]|null}; meta:Factor;
};
const quality:Record<string,string> = {
  Ready:"Доступно", Missing:"Нет данных", Offline:"Источник отключён", Warmup:"Прогрев",
  Gap:"Пропуск", Delayed:"Задержка", Stale:"Данные устарели", Expired:"Срок истёк",
  Unaligned:"Интервалы не совпадают", Undefined:"Значение не определено",
};

function events(m:Market, ctx:Context) {
  const x = m.evidence;
  const factors:[string, Factor][] = [["R05 · Движение цены",ctx.r05],["R06 · Фьючерс",ctx.r06],
    ["R07 · Календарь событий",ctx.r07],["R08 · Связь рядов",ctx.r08],
    ["R09 · Новости",ctx.r09],[`META · ${esc(ctx.profile.external)}`,ctx.meta]];
  const news = ctx.r09.value ?? [];
  const previous = m.bars[m.bars.length-2]?.ema3;
  const reference = previous==null ? "" : ` Уровень до контакта — ${decimal(previous/1e12)} ₽.`;
  return `<section class="panel diagnosis"><h3>События на момент решения</h3>
    <p>H1 · изменение EMA(1) за час ${decimal(x.hour_slope/1e12)} ₽. Закрытие ${utc(x.hour_end)}.</p>
    <p>M5 · контакт с поддержкой. Редакция зоны № ${m.zoneRevision}. Предыдущих касаний этой редакции — ${x.previous_contacts}.</p>
    <p>${x.ema_touch===null ? "EMA(3) не готова" : x.ema_touch ? "Есть касание EMA(3)" : "Нет касания EMA(3)"}. ${x.wedge ? "Подтверждён сужающийся клин." : "Клин не подтверждён."}${reference}</p>
    <p>${esc(ctx.profile.external)} · ${x.external_falling===null ? "нет данных" : x.external_falling ? "снижение" : "снижения нет"}.</p>
    ${news.map(n=>`<p><b>${esc(ctx.profile.source)} · ${esc(n.id)} · ред. ${n.rev}</b><br>
      Значение ${n.actual??"неизвестно"}, ожидание ${n.expected??"неизвестно"}.${n.surprise==null ? "" :
        n.surprise>0 ? " Выше ожиданий." : n.surprise<0 ? " Ниже ожиданий." : " Совпало с ожиданием."}<br>
      <span class="hint">Публикация ${utc(n.published)}<br>Получение ${utc(n.received)}</span></p>`).join("")}
    <details><summary>Источники и доступность</summary>
      <p class="hint">${esc(ctx.version)} · пакет событий № ${ctx.cut} · календарь № ${m.calendar}</p>
      ${factors.map(([name,v])=>`<p>${name} · ${quality[v.quality]??"Статус неизвестен"}
        ${v.known===null ? "" : `<br><span class="hint">Известно с ${utc(v.known)}</span>`}</p>`).join("")}
    </details></section>`;
}

export function chart(root:HTMLElement, card:Card, progress:Progress) {
  const m = card.market;
  const ctx:Context = JSON.parse(m.evidence.context);
  plot(root,card,progress,ctx.r09.value?.map(n=>n.received)??[],events(m,ctx));
}

export function explain(root:HTMLElement, card:Card) {
  const m = card.market;
  const summary = m.targets.some(e=>e.published)
    ? "Прогноз основан на проверенных частотах. К числу наблюдений каждого класса прибавлена единица, к общему числу — три."
    : "Нет опубликованного прогноза. У каждой цели своя проверка достаточности данных.";
  root.innerHTML = `<p class="hint">${summary}</p>
    ${m.targets.map(e=>`<section class="panel diagnosis">
      <h3>${targets[e.target].title}</h3>
      <p class="hint">${targets[e.target].span}</p>
      ${distribution(e)}
      <p class="hint">Эпизодов в базе — ${e.counts.reduce((a,b)=>a+b)}. ${e.published ? `По классам — ${e.counts.join(" / ")}.` : targets[e.target].classes.map((name,i)=>name+" — "+e.counts[i]).join(", ")+"."}</p>
      <details><summary>Обоснование</summary><p>${esc(e.explanation)}</p></details>
      ${research(e)}
    </section>`).join("")}
    ${events(m, JSON.parse(m.evidence.context))}
    <p class="hint">${esc(m.versions)}</p>`;
}

export function fact(root:HTMLElement, card:Card, progress:Progress, choice:Side|null) {
  const {fact:f, at} = progress;
  const m = card.market;
  root.innerHTML = `<section class="panel diagnosis">
    <h3>${f ? "Получены подтверждённые свечи" : at<m.due ? "Срок ещё не наступил" : "Не хватает данных"}</h3>
    <p>Срок прогноза · ${utc(m.due)}</p>
    ${f ? `<p>Факт доступен с ${utc(f.known)} · срез № ${f.batch}</p>` : ""}
    ${progress.stage===3 ? `<p>Поздняя поправка · срез № ${progress.batch}. Сохранены исходный прогноз и первый доступный факт.</p>` : ""}
    ${choice ? `<p>Ваш выбор · <b>${sides[choice]}</b></p><p class="hint">Сделка не совершалась. Сверяем только прогноз движения цены.</p>` : ""}
  </section>
  ${m.targets.map(e=>`<section class="panel diagnosis"><h3>${targets[e.target].title}</h3>
    ${distribution(e,f??undefined)}</section>`).join("")}`;
}
