// Проверка порядка вызовов WebView без устройства и внешних зависимостей.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { runInNewContext } = require("node:vm");
const turn = () => new Promise(resolve => setImmediate(resolve));

for (const action of ["close", "cancel"]) {
  test("Новый запрос дожидается подтверждения " + action, async () => {
    const handlers = {}, fields = {}, log = [];
    const addEventListener = (name, fn) => handlers[name] = fn;
    const document = {
      hidden: false, addEventListener, querySelectorAll: () => [],
      getElementById: id => fields[id] ??= {},
    };
    const previous = { batch: 1, bars: 288, ema200: 102, decision: 600, closed: 600, synced: 600 };
    let finish, acknowledge;
    async function invoke(name, args) {
      if (name === "load_demo") return null;
      if (name === "sim_control") {
        if (args.action === action) await new Promise(resolve => acknowledge = resolve);
        log.push(args.action);
        return;
      }
      log.push(args.update ? "refresh" : "saved");
      if (args.update && !finish) return new Promise(resolve => finish = resolve);
      return previous;
    }
    runInNewContext(readFileSync(__dirname + "/../dist/main.js", "utf8"), {
      document, window: { addEventListener }, __TAURI__: { core: { invoke } },
    });
    await turn();
    assert.deepEqual(log, ["open", "saved", "refresh"]);
    assert.match(fields.average.textContent, /102,0000/);
    if (action === "close") {
      handlers.pagehide();
      handlers.pageshow();
    } else {
      fields.refresh.onclick();
    }
    finish(null);
    await turn();
    if (action === "cancel") fields.refresh.onclick();
    await turn();
    assert.equal(log.filter(v => v === "refresh").length, 1);
    acknowledge();
    await turn();
    assert.equal(log.filter(v => v === "refresh").length, 2);
    assert.ok(log.indexOf(action) < log.lastIndexOf("refresh"));
    assert.equal(fields["sync-status"].textContent, "Новых свечей нет");
    assert.equal(fields.refresh.disabled, false);
  });
}
