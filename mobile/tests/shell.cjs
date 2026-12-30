const {test} = require("node:test");
const assert = require("node:assert/strict");
const turn = () => new Promise(resolve => setImmediate(resolve));

async function setup() {
  const {deskQueue} = await import("../dist/requests.js");
  const calls = [], running = [], responses = [], errors = [];
  let release;
  const invoke = async (command, args) => {
    if (command === "desk_control") {
      if (args.action === "cancel") await new Promise(resolve => release = resolve);
      calls.push(args.action);
      return;
    }
    assert.equal(command, "desk");
    calls.push(args.request);
    return new Promise((ok, fail) => running.push({ok, fail}));
  };
  const q = deskQueue(invoke, (view) => responses.push(view), text => errors.push(text));
  q.visible(true);
  await turn();
  return {q, calls, running, responses, errors, unblock: () => release()};
}

test("При открытии карточка видна до обновления. Сбой сохраняет её", async () => {
  const {calls, running, responses, errors} = await setup();
  assert.deepEqual(calls, ["open", {op:"open"}]);
  running[0].ok({card: {id:"1"}});
  await turn();
  assert.equal(responses[0].card.id, "1");
  assert.deepEqual(calls.at(-1), {op:"refresh"});
  running[1].fail("Неполная история");
  await turn();
  assert.equal(responses.length, 1);
  assert.match(errors.at(-1), /Неполная история/);
});

test("Прежняя карточка не вытесняет новый инструмент и размер. Повтор объединяется", async () => {
  const {q, running, calls, responses, unblock} = await setup();
  running[0].ok({card:null});
  await turn();
  const next = {op:"select", key:"SIM.B", lots:4};
  q.send({op:"select", key:"SIM.A", lots:2});
  await turn();
  q.send({...next, lots:3});
  q.send(next);
  q.send(next);
  await turn();
  running[1].ok({card:{id:"old"}});
  await turn();
  assert.equal(running.length, 2);
  unblock();
  await turn();
  assert.deepEqual(calls.slice(-2), ["cancel", next]);
  running[2].ok({card:{id:"new"}});
  await turn();
  assert.deepEqual(responses.map(v => v.card?.id), [undefined, "new"]);
  const save = {op:"save", id:"new", choice:"hold"};
  q.send(save);
  q.send(save);
  await turn();
  assert.equal(calls.filter(v => v.op === "save").length, 1);
});

test("Скрытие экрана останавливает запуск. Возврат ждёт завершения отменённой команды", async () => {
  const {q, running, calls, responses} = await setup();
  q.visible(false);
  q.send({op:"refresh"});
  q.visible(true);
  await turn();
  assert.equal(running.length, 1);
  running[0].ok({card:{id:"late"}});
  await turn();
  assert.deepEqual(calls, ["open", {op:"open"}, "close", "open", {op:"open"}]);
  assert.deepEqual(responses, []);
});

test("Поздняя ошибка после отмены не относится к текущему расчёту", async () => {
  const {q, running, errors, unblock} = await setup();
  q.cancel();
  await turn();
  running[0].fail("Старая ошибка");
  unblock();
  await turn();
  assert.deepEqual(errors, []);
});
