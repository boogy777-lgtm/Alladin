import type {Card, Entry, Option, Progress, Side, Status} from "./contract.js";
import {esc, money, pct, sides, utc} from "./format.js";

const paths = {
  overview: "M3 3h7v8H3z M14 3h7v4h-7z M3 15h7v6H3z M14 11h7v10h-7z",
  chart: "M5 5v3m0 8v3 M3 8h4v8H3z M12 2v3m0 7v4 M10 5h4v7h-4z M19 7v4m0 7v4 M17 11h4v7h-4z",
  portfolio: "M4 5h15a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a3 3 0 0 1 3-3h10 M21 11h-5a2 2 0 0 0 0 4h5",
  journal: "M6 3h13v18H6z M3 7h5 M3 12h5 M3 17h5 M11 8h5 M11 12h4",
  sync: "M20 5v6h-6 M4 19v-6h6 M20 11a8 8 0 0 0-14-4 M4 13a8 8 0 0 0 14 4",
  stop: "M6 6h12v12H6z", next:"m9 6 6 6-6 6", back:"m14 5-7 7 7 7",
  forecast:"M3 20v-6m6 6V7m6 13V4m6 16V9",
  fact:"M3 12a9 9 0 1 0 18 0 9 9 0 1 0-18 0 M12 7v5l3 2",
};
export function icon(name:keyof typeof paths) {
  return `<svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
    <path d="${paths[name]}"/></svg>`;
}

const statuses:Record<Status,string> = {Allowed:"Допущено", Blocked:"Запрет", Unknown:"Допуск неизвестен"};
const signed = (n:number) => (n > 0 ? "+" : "") + String(n).replace("-", "−");
const row = (label:string, value:string) => `<div><dt>${label}</dt><dd>${value}</dd></div>`;
const status = (s:Status) => `<span class="${s}">${statuses[s]}</span>`;
const legacy = '<button class="text-btn" data-page="legacy">Имитатор SIM и пример EMA200</button>';

export function start() {
  return `<section class="intro">
    <div class="eyebrow">Локальный архив пуст</div>
    <h1>Выберите пример</h1>
    <p>Сравните, как изменятся результат и риск портфеля при сохранении позиции, в лонге и в шорте.</p>
    <button class="sample panel" data-sample="SIM.A">${icon("forecast")}
      <span><b>SIM.A · Прогноз</b><small>Проверьте три цели и сопоставьте прогноз с фактом.</small></span>${icon("next")}</button>
    <button class="sample panel" data-sample="SIM.B">${icon("chart")}
      <span><b>SIM.B · Отказ от прогноза</b><small>Посмотрите, как оценивается риск при короткой истории.</small></span>${icon("next")}</button>
    <p class="hint">Данные синтетические. Все расчёты и решения остаются на устройстве.</p>
    ${legacy}</section>`;
}

function inputs(c:Card) {
  return `<div class="inputs">
    <label>Инструмент
      <select id="instrument">${["SIM.A","SIM.B"].map(k =>
        `<option ${k === c.key ? "selected" : ""}>${k}</option>`).join("")}</select>
    </label>
    <form id="target">
      <label for="lots">Цель, лоты</label>
      <div class="stepper">
        <button type="button" data-step="-1" aria-label="На один лот меньше">−</button>
        <input id="lots" inputmode="numeric" enterkeyhint="done" type="number" min="1" max="1000000" required value="${c.lots}">
        <button type="button" data-step="1" aria-label="На один лот больше">+</button>
      </div>
    </form>
  </div>`;
}

function comparison(c:Card, selected:Side) {
  return `<div class="comparison panel">
    <div class="compare-head"><span>Вариант</span><span>Ожидание</span><span>ES95</span></div>
    ${c.options.map(o => `<button class="variant" data-side="${o.side}" aria-pressed="${selected === o.side}">
      <span>${sides[o.side]} <b>${signed(o.target)}</b></span>
      <span class="${o.expected.startsWith("-") ? "loss" : "gain"}">${money(o.expected,true)}</span>
      <span>${money(o.es)}</span>
      <small>${status(o.status)}</small>
      <small>Убыток ${pct(o.lossBps)}</small>
      <small>Δ ${money(o.change,true)}</small>
      <small class="collateral">Обеспечение · ${money(o.required)}</small>
    </button>`).join("")}
  </div>`;
}

function expenses(c:Card, o:Option) {
  return `<details class="fold"><summary>Расходы и ограничения</summary><dl>
    ${row("Комиссия",money(o.fee))}${row("Проскальзывание",money(o.slip))}
    ${row("Плата за заём",money(o.borrow))}${row("Объём",status(o.volume))}
    ${row("Доступность займа",status(o.loan))}${row("Обеспечение",status(o.margin))}
  </dl></details>
  <details class="fold"><summary>Сценарии и стресс</summary>
    <p class="hint">Ручной стресс не входит в ожидание и ES95.</p>
    <dl>${row("Цена стресса",money(c.settings.stressPrice))}
      ${row("Результат при стрессе",money(o.stress,true))}
      ${row("Ограничения при стрессе",status(o.stressStatus))}</dl>
    <p class="hint">Каждая строка — один завершённый эпизод. Набор и веса одинаковы для всех вариантов.</p>
    <table><thead><tr><th>Срез факта</th><th>Вес</th><th>Результат</th></tr></thead><tbody>
      ${c.cases.map((path,i) => `<tr><td>№ ${path.batch}</td><td>${pct(path.weight)}</td><td>${money(o.results[i],true)}</td></tr>`).join("")}
    </tbody></table>
  </details>`;
}

function metrics(c:Card, p:Progress, o:Option, choice:Side|null) {
  return `<div class="title-row"><h2>Портфель</h2><span>Позиция · ${signed(c.settings.initial)} лот.</span></div>
  ${c.settings.initial === 0 ? '<p class="hint">«Сохранить» означает ждать без позиции.</p>' : ''}
  ${comparison(c,o.side)}
  <p class="hint">Ожидание после расходов. ES95 — средний убыток в худших 5 % исходов. Δ — разница с сохранением позиции.</p>
  <div class="selection panel">
    <div class="title-row"><h2>${sides[o.side]}</h2>${status(o.status)}</div>
    <dl>${row("Итог, лоты",signed(o.target))}${row("Изменение, лоты",signed(o.delta))}
        ${row("Расходы",money(o.cost))}</dl>
    ${expenses(c,o)}
    ${choice || p.stage ? "" : `<button class="primary" data-op="save">Записать решение</button>
      <small>Вы выбрали «${sides[o.side]}». Запись не меняет позицию и не отправляет заявку.</small>`}
  </div>`;
}

function versions(c:Card) {
  return `<details class="fold"><summary>Параметры и источник</summary>
    <dl>${row("Инструмент",c.key+" · OFFLINE")}${row("Срез",String(c.market.batch))}
      ${row("Источник","SIM · учебный архив")}
      ${row("Свеча M5 закрылась",utc(c.market.decision))}
      ${row("Расчёт на устройстве",utc(c.calculated))}
      ${row("Срок прогноза",utc(c.market.due))}
      ${row("Календарь",String(c.market.calendar))}
      ${row("Версия портфеля",esc(c.revision))}
      ${row("Методики",esc(c.market.versions))}${row("Расчёт №",esc(c.id))}</dl>
    <p class="hint">У support/1 один горизонт. Для реакции 12 свечей включают контакт. Для направления, первой границы и риска берутся 12 следующих свечей.</p>
    <button class="secondary" data-page="portfolio">Параметры портфеля</button>
  </details>`;
}

export function overview(c:Card, p:Progress, selected:Side, choice:Side|null, archive:boolean) {
  const o = c.options.find(x => x.side === selected) ?? c.options[0];
  const refusal = c.market.targets.find(t => t.reason)?.reason;
  return `${archive ? `<p class="hint">Исходная цель · ${c.lots} лот.</p>` : inputs(c)}
    <div class="stamp">
      <b>${c.key} · OFFLINE · M5 · 12 свечей</b>
      <span>Закрытие · ${utc(c.market.decision)}</span>
      <span>${p.stage ? "Срок истёк" : "До"} · ${utc(c.market.due)}</span>
    </div>
    ${choice ? `<div class="receipt">${icon("journal")} Записано · ${sides[choice]}</div>` : ""}
    ${refusal ? `<p class="warning">Отказ от прогноза · ${esc(refusal)} Риск рассчитывается отдельно.</p>` : ""}
    ${o ? metrics(c,p,o,choice) : `<div class="panel"><h2>Портфель отключён</h2>
      <p class="hint">Доступна оценка инструмента. Для расчёта денежного результата и риска нужен портфель.</p>
      <button class="secondary" data-page="portfolio">Открыть портфель</button></div>`}
    <div class="actions">
      <button data-page="forecast">${icon("forecast")}Прогноз и события${icon("next")}</button>
      <button data-page="chart">${icon("chart")}График и уровни${icon("next")}</button>
      <button data-page="fact">${icon("fact")}Сверка с фактом${icon("next")}</button>
    </div>
    ${versions(c)}
    ${!archive ? legacy : ""}`;
}

export function clock(p:Progress, choice:Side|null, archive:boolean) {
  const step = ["Перейти к сроку","Получить факт","Принять исправление"][p.stage];
  return `<section class="clock panel">
    <h2>Учебное время</h2><p class="hint">${utc(p.at)} · Срез № ${p.batch}</p>
    ${p.stage === 0 && !choice ? '<p class="warning">После перехода к сроку записать решение по этому срезу уже нельзя.</p>' : ""}
    ${step ? `<button class="primary" data-op="advance">${step}</button>` : ""}
    ${!archive && p.stage > 0 ? '<button class="secondary" data-op="restart">Повторить пример</button>' : ""}
  </section>`;
}

export function journal(entries:Entry[]) {
  return entries.length ? entries.map(e => `<button class="entry panel" data-id="${esc(e.id)}">
    <span><b>${e.key} · ${sides[e.choice]}</b><small>Цель · ${e.lots} лот. · № ${esc(e.id)}</small>
      <small>${utc(e.saved)}</small><span class="stage">${["До срока","Ждём данные","Факт получен","После исправления"][e.stage]}</span></span>
    ${icon("next")}</button>`).join("") :
    '<p class="panel">Журнал пуст. На экране «Обзор» выберите вариант и нажмите «Записать решение».</p>';
}
