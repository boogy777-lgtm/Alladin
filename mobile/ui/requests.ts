import type {Request, View} from "./contract.js";

type Invoke = (name:string, args:object) => Promise<unknown>;

// Один исполнитель на SQLite. Только последнее намерение пользователя
// ждёт освобождения Ticket. Управляющие команды никогда не ждут самого расчёта.
export function deskQueue(invoke:Invoke, receive:(view:View, request:Request)=>void,
                          fail:(error:string)=>void, busy:(request:Request|null)=>void = () => {}) {
  let visible = false;
  let latest:Request|null = null;
  let executing = false;
  let interrupted = false;
  let controls = Promise.resolve();
  function control(action:"open"|"close"|"cancel") {
    controls = controls.then(() => invoke("desk_control", {action})).then(() => {})
      .catch(() => fail("Не удалось передать команду приложению."));
  }

  async function run() {
    if (executing) return;
    executing = true;
    while (latest && visible) {
      const current:Request = latest;
      await controls;
      if (latest !== current) continue;
      interrupted = false;
      let view:View;
      try {
        view = await invoke("desk", {request:current}) as View;
      } catch (error) {
        if (latest !== current) continue;
        latest = null;
        fail(typeof error === "string" ? error : "Не удалось открыть расчёт.");
        continue;
      }
      if (latest !== current) continue;
      latest = null;
      receive(view, current);
      if (!latest && current.op === "open" && view.card) send({op:"refresh"});
    }
    executing = false;
    busy(null);
  }
  function stop(action:"close"|"cancel") {
    latest = null;
    if (!interrupted || action === "close") control(action);
    interrupted = true;
  }
  function send(request:Request) {
    if (!visible || JSON.stringify(request) === JSON.stringify(latest)) return;
    if (latest) stop("cancel");
    latest = request;
    busy(request);
    void run();
  }
  return {
    send,
    cancel() { if (latest) stop("cancel"); },
    visible(on:boolean) {
      if (visible === on) return;
      visible = on;
      if (!on) return stop("close");
      control("open");
      send({op:"open"});
    }
  };
}
