const {test} = require("node:test");
const assert = require("node:assert/strict");
const {explain, fact, chart} = require("../dist/detail.js");

const distribution = [0.2, 0.3, 0.5];
const candidate = {
  raw: distribution, calibrated: null, weights: [1,0,0],
  without_group: [null, distribution, distribution],
  without_level: [0.25, 0.25, 0.5], without_wedge: [0.5, 0.25, 0.25],
};
function card() {
  const absent = {quality:"Missing", value:null, known:null};
  return {id:"5", market:{
    batch:8, calendar:1, versions:"meta/1", decision:600, due:4200, zoneRevision:3, zone:[99000000,100000000],
    boundaries:[99999990,100000010],
    bars:[{end:600,ohlc:[100000000,130000000,100000000,100000000],ema3:null,ema9:null}],
    targets:["Reaction","Direction","FirstBoundary"].map(target=>({
      target, published:distribution, base:distribution, counts:[1,2,4], reason:null,
      explanation:"Контроль <script>",groups:[distribution,null,null], duplicate_of:[null,0,null],
      candidates:[candidate,null]})),
    evidence:{hour_end:300,hour_slope:-1e12,previous_contacts:1,wedge:true,ema_touch:false,
      external_falling:null, negative_surprise:null,
      context:JSON.stringify({version:"context/2",cut:2,decision:600,batch:8,profile:{source:"SIM",external:"B"},
        r05:absent,r06:absent,r07:absent,r08:absent,r09:absent,meta:absent})}
  }};
}
test("Разбор разделяет базу, исключение групп и причину отказа", () => {
  const root = {}, c = card();
  Object.assign(c.market.targets[1], {published:null, reason:"Окно проверки не закрыто."});
  explain(root,c);
  assert.match(root.innerHTML,/Окно проверки не закрыто/);
  assert.match(root.innerHTML,/Без клина/);
  assert.match(root.innerHTML,/Без повторных касаний/);
  assert.match(root.innerHTML,/дубль/i);
  assert.match(root.innerHTML,/25,00/);
  assert.doesNotMatch(root.innerHTML,/NaN|undefined|<script>/);
});
test("Сверка различает ожидание, задержку, спорный и подтверждённый исходы", () => {
  const root = {}, c = card();
  fact(root,c,{stage:0,at:600,fact:null},"hold");
  assert.match(root.innerHTML,/Срок ещё не наступил/);
  fact(root,c,{stage:1,at:4200,fact:null},"long");
  assert.match(root.innerHTML,/Не хватает данных/);
  const known = {batch:10,known:4220,reaction:"Bounce",direction:"Flat",path:"Ambiguous"};
  fact(root,c,{stage:2,at:4220,fact:known},"long");
  assert.match(root.innerHTML,/Спорный исход/);
  assert.match(root.innerHTML,/Отскок/);
  assert.match(root.innerHTML,/Без изменения/);
  fact(root,c,{stage:3,batch:11,at:4300,fact:{...known,path:"Lower"}},"long");
  assert.match(root.innerHTML,/Нижняя/);
  assert.doesNotMatch(root.innerHTML,/Спорный исход|NaN|undefined/);
});
test("График показывает только полученные свечи и сохраняет точность границ", () => {
  const root = {querySelector:id=>slots[id]??={},querySelectorAll:()=>[]}, slots={};
  const progress = {stage:0,at:600,fact:null,after:[]};
  chart(root,card(),progress);
  const html = root.innerHTML + Object.values(slots).map(el=>el.innerHTML).join("");
  assert.match(html,/99,999990/);
  assert.match(html,/100,000010/);
  assert.match(html,/Открытие/);
  assert.doesNotMatch(html,/NaN|undefined|Infinity/);
});
test("При трёх отказах нет утверждения о публикации или исследовательского прогноза", () => {
  const root={}, c=card();
  for (const t of c.market.targets) Object.assign(t,{
    published:null,base:null,reason:"Менее шести наблюдений.",counts:[1,1,1],
    candidates:[null,null],groups:[null,null,null],duplicate_of:[null,null,null]
  });
  explain(root,c);
  assert.match(root.innerHTML,/Нет опубликованного прогноза/);
  assert.doesNotMatch(root.innerHTML,/Публикуется проверенная|<meter|0,00/);
});
test("Перемещение по свечам, возврат к контакту и граница истории после подтверждения", () => {
  const slots={}, buttons=["prev","next","contact","in","out"].map(move=>({dataset:{move}}));
  const root = {querySelector:id=>slots[id]??={},querySelectorAll:s=>s==="[data-move]" ? buttons:[]};
  const c=card(), contact=c.market.bars[0];
  c.id="other";
  c.market.bars.unshift({...contact,end:300,ohlc:[1e8,1e8,1e8,1e8]});
  const p={stage:0,at:600,fact:null,after:[]};
  chart(root,c,p);
  assert.equal(buttons[1].disabled,true);
  buttons[0].onclick();
  chart(root,c,p);
  assert.match(slots[".readout"].innerHTML,/До решения/);
  buttons[2].onclick();
  assert.match(slots[".readout"].innerHTML,/Контакт/);
  assert.doesNotMatch(root.innerHTML,/Заливка — после решения/);
  chart(root,c,{stage:2,at:4300,after:[{...contact,end:900}]});
  buttons[1].onclick();
  assert.match(slots[".readout"].innerHTML,/После решения/);
});
