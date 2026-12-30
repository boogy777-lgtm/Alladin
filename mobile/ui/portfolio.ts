import type {Card, Settings} from "./contract.js";
import {esc, money, utc} from "./format.js";

// В полях ввода — рубли или проценты. Обмен с Rust — копейки или базисные пункты.
export function minor(input:string):string {
  const match = /^(-?)(\d+)(?:[,.](\d{1,2}))?$/.exec(input.trim().replace(/\u2212/g, "-"));
  if (!match) throw Error("Введите число с точностью до двух знаков после запятой.");
  return String(BigInt(match[1]+match[2]+(match[3] || "").padEnd(2,"0")));
}

function decimal(raw:string|number|null) {
  if (raw === null) return "";
  const digits=String(raw).replace("-","").padStart(3,"0");
  return (String(raw).startsWith("-") ? "-" : "") + digits.slice(0,-2) + "," + digits.slice(-2);
}

export function portfolio(root:HTMLElement, card:Card, submit:(s:Settings)=>void, readonly:boolean) {
  const s = card.settings;
  const line = (k:Exclude<keyof Settings,"enabled"|"available">, label:string, scale=true, optional=false) =>
    `<label class="ledger-field"><span>${label}</span>
      <input name="${k}" type="text" inputmode="${k==="initial"||k==="cash" ? "text":scale?"decimal":"numeric"}"
       ${optional?'placeholder="Неизвестно"':"required"} maxlength="24"
       value="${esc(scale ? decimal(s[k]) : s[k] ?? "")}">
    </label>`;
  root.innerHTML=`
    <div class="ledger-value panel">
      <span>${esc(card.key)} · Версия ${esc(card.revision)}</span>
      <strong>${s.enabled ? money(card.value) : "Без портфеля"}</strong>
      <p class="hint">Стоимость на момент решения · ${utc(card.market.decision)}</p>
    </div>
    <form class="ledger">
      <label class="ledger-enable"><input type="checkbox" name="enabled" ${readonly?"disabled":""} ${s.enabled?"checked":""}>
        Учитывать учебный портфель</label>
      <p class="hint">Параметры относятся только к ${esc(card.key)}. Без портфеля доступны график и прогноз по инструменту.</p>
      <fieldset>
        <legend>Деньги и позиция</legend>
        ${line("cash","Остаток, ₽")}
        ${line("initial","Позиция, лоты",false)}
        ${line("units","Единиц в лоте",false)}
        <p class="hint">Отрицательная позиция означает шорт. Ноль означает, что позиции нет.</p>
      </fieldset>
      <fieldset>
        <legend>Расходы на лот, ₽</legend>
        ${line("buy","Комиссия за покупку")}
        ${line("sell","Комиссия за продажу")}
        ${line("slipBuy","Проскальзывание при покупке")}
        ${line("slipSell","Проскальзывание при продаже")}
        ${line("borrow","Заём на весь срок")}
      </fieldset>
      <fieldset>
        <legend>Ограничения</legend>
        ${line("maxLots","Лимит позиции, лоты",false,true)}
        ${line("collateral","Доступное обеспечение, ₽",true,true)}
        ${line("marginBps","Ставка обеспечения, %",true,true)}
        <label class="ledger-field">Заём для шорта
          <select name="available">${[["true","Доступен"],["false","Запрещён"],["null","Неизвестно"]].map(
            ([k,name])=>`<option value="${k}" ${k===String(s.available)?"selected":""}>${name}</option>`).join("")}</select>
        </label>
        <p class="hint">Пустое поле означает, что лимит или ставка неизвестны. Ноль задаёт явное ограничение.</p>
      </fieldset>
      <fieldset>
        <legend>Ручной стресс</legend>
        ${line("stressPrice","Цена к сроку, ₽")}
        <p class="hint">Сценарий без вероятности. Результат не входит в ожидание и ES95.</p>
      </fieldset>
      ${readonly?'<p class="hint">В журнале показана исходная ведомость. Редактирование недоступно.</p>':
        '<button class="primary" type="submit">Применить и пересчитать</button>'}
    </form>`;
  const form=root.querySelector("form")!;
  const enabled=form.elements.namedItem("enabled") as HTMLInputElement;
  const toggle=()=>form.querySelectorAll("fieldset").forEach(f=>f.disabled=readonly||!enabled.checked);
  toggle();
  if (readonly) return;
  enabled.onchange=toggle;
  const field=(k:keyof Settings)=>form.elements.namedItem(k) as HTMLInputElement;
  form.oninput=event=>(event.target as HTMLInputElement).setCustomValidity("");
  form.onsubmit=event=>{
    event.preventDefault();
    if (!enabled.checked) return submit({...s,enabled:false});
    let current=field("initial");
    function read(k:keyof Settings, scaled=true):string {
      current=field(k);
      const raw=current.value.trim();
      if (scaled) return minor(raw);
      if (!/^-?\d+$/.test(raw)) throw Error("Введите целое число лотов или единиц.");
      return raw;
    }
    function count(k:keyof Settings,min=0,max=1_000_000) {
      const n=Number(read(k,k==="marginBps"));
      if (!Number.isSafeInteger(n)||n<min||n>max) throw Error(
        k==="marginBps"?"Допустимая ставка от 0 до 100 %.":`Допустимое значение от ${min} до ${max}.`);
      return n;
    }
    function amount(k:keyof Settings) {
      const n=read(k);
      if (k!=="cash" && BigInt(n)<0n) throw Error("Введите неотрицательную сумму.");
      if (k==="stressPrice" && n==="0") throw Error("Цена должна быть больше нуля.");
      return n;
    }
    try {
      submit({enabled:true, initial:count("initial",-1_000_000), units:count("units",1),
        cash:amount("cash"), buy:amount("buy"), sell:amount("sell"),
        slipBuy:amount("slipBuy"), slipSell:amount("slipSell"), borrow:amount("borrow"),
        collateral:field("collateral").value.trim()?amount("collateral"):null,
        maxLots:field("maxLots").value.trim()?count("maxLots"):null,
        marginBps:field("marginBps").value.trim()?count("marginBps",0,10_000):null,
        available:field("available").value==="null" ? null : field("available").value==="true",
        stressPrice:amount("stressPrice")});
    } catch (error) {
      current.setCustomValidity(error instanceof Error ? error.message : "Проверьте значение.");
      current.reportValidity();
    }
  };
}
