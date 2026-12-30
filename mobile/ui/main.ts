type Action = "open" | "import" | { select: 2 | 3 };
type Card = {
  batch: 2 | 3;
  imported: number;
  known: number;
  candle: { ts: number; low: number; high: number; open: number; close: number };
  report: {
    bars: number; ema200_microticks: number | null;
    contacts: number; bounces: number; targets: number; stops: number;
  };
};
type Saved = {
  batch: number; bars: number; ema200: number | null;
  decision: number; closed: number; synced: number;
};
declare const __TAURI__: {
  core: {
    invoke(command: "load_demo", args: { action: Action }): Promise<Card | null>;
    invoke(command: "sim_card", args: { update: boolean }): Promise<Saved | null>;
    invoke(command: "sim_control", args: { action: "close" | "open" | "cancel" }): Promise<void>;
  }
};

const el = (id: string) => document.getElementById(id)!;
const set = (id: string, value: string | number) => el(id).textContent = String(value);
const utc = (ts: number) => new Date(ts * 1000).toISOString().slice(0, 19).replace("T", " ") + " UTC";

function draw({ batch, known, imported, candle, report }: Card) {
  el("second").setAttribute("aria-pressed", String(batch === 2));
  el("third").setAttribute("aria-pressed", String(batch === 3));
  const target = report.targets === 1 && report.stops === 0;
  const stop = report.stops === 1 && report.targets === 0;
  el("card").dataset.state = target ? "up" : stop ? "down" : "";
  set("outcome", target ? "Сначала цель" : stop ? "Сначала стоп" : "Исход не определён");
  set("detail", "Границы в 10 тиках от открытия · горизонт 12 свечей");
  // Use one price scale for both versions of this fixed exercise.
  const x = (price: number) => String(20 + (price - 990) * 9);
  for (const [id, from, to] of [
    ["wick", candle.low, candle.high], ["body", candle.open, candle.close]
  ] as const) {
    el(id).setAttribute("x1", x(from));
    el(id).setAttribute("x2", x(to));
  }
  for (const id of ["low", "high"] as const) {
    el(id).setAttribute("x", x(candle[id]));
    set(id, candle[id]);
  }
  set("open", candle.open);
  set("close", candle.close);
  set("bars", report.bars);
  set("ema", report.ema200_microticks === null ? "Прогрев" :
    (report.ema200_microticks / 1e6).toFixed(6).replace(".", ","));
  set("contacts", report.contacts + " / " + report.bounces);
  set("closed", utc(candle.ts + 300));
  set("known", utc(known));
  set("imported", utc(imported));
}

async function load(action: Action) {
  const buttons = document.querySelectorAll<HTMLButtonElement>("#legacy button:not(#refresh, [data-back])");
  buttons.forEach(b => b.disabled = true);
  el("retry").hidden = true;
  set("status", action === "import" ? "Загружаем три файла…" : "Открываем архив…");
  try {
    const card = await __TAURI__.core.invoke("load_demo", { action });
    if (card) draw(card);
    el("empty").hidden = !!card;
    el("card").hidden = !card;
    set("status", card ? "Срез " + card.batch + " сохранён на устройстве" : "");
  } catch (error) {
    set("status", typeof error === "string" ? error : "Не удалось открыть локальный архив.");
    el("retry").hidden = false;
    el("retry").onclick = () => load(action);
  } finally {
    buttons.forEach(b => b.disabled = false);
  }
}

el("import").onclick = () => load("import");
el("second").onclick = () => load({ select: 2 });
el("third").onclick = () => load({ select: 3 });
let opened = false;

// У карточки имитатора свой файл и свой цикл. Выбор среза P1 от него не зависит.
const refresh = el("refresh") as HTMLButtonElement;
const invoke = __TAURI__.core.invoke;
let active = false;
let busy = false;
let generation = 0;
let saved: Saved | null = null;

// Задержанное подтверждение закрытия или отмены относится к прежнему запуску.
// Только короткие команды управления идут последовательно. Работу можно прервать.
let pending = Promise.resolve();
function control(action: "open" | "close" | "cancel") {
  const sent = pending.then(() => invoke("sim_control", { action }));
  pending = sent.catch(() => { set("sync-status", "Ошибка связи с приложением"); });
  return sent;
}

function showSaved(card: Saved) {
  saved = card;
  el("saved").hidden = false;
  set("average", card.ema200 === null ? "Прогрев" : card.ema200.toFixed(4).replace(".", ",") + " ₽");
  set("sample", card.bars + " свечей · № " + card.batch);
  set("last-bar", utc(card.closed));
  set("calculated", utc(card.decision));
  set("synced", utc(card.synced));
}

async function synchronize(opening: boolean) {
  if (!active || busy) return;
  busy = true;
  const id = generation;
  try {
    await control("open");
    if (id !== generation) return;
    if (opening) {
      const previous = await invoke("sim_card", { update: false });
      if (id !== generation) return;
      if (previous) showSaved(previous);
    }
    const before = saved?.batch;
    set("sync-status", saved ? "Проверяем пропуски в истории…" : "Загружаем первые сутки…");
    refresh.disabled = false;
    set("refresh", "Отменить");
    const result = await invoke("sim_card", { update: true });
    if (id !== generation || !result) return;
    showSaved(result);
    set("sync-status", before === result.batch ? "Новых свечей нет" : "Расчёт сохранён");
  } catch (error) {
    if (id === generation) {
      const why = typeof error === "string" ? error : "Ошибка обновления";
      set("sync-status", why + (saved ? " · Показан предыдущий расчёт" : " · Нет сохранённых данных"));
    }
  } finally {
    busy = false;
    set("refresh", "Обновить");
    refresh.disabled = !active;
    // При быстром возврате сначала освободить билет отменённой операции.
    if (active && id !== generation) void synchronize(true);
  }
}

function visibility(visible: boolean) {
  visible = visible && !el("legacy").hidden;
  if (visible && !opened) {
    opened = true;
    void load("open");
  }
  if (visible === active) return;
  active = visible;
  generation++;
  refresh.disabled = true;
  if (visible) void synchronize(true);
  else void control("close");
}

refresh.onclick = () => {
  if (!busy) return void synchronize(false);
  refresh.disabled = true;
  set("sync-status", "Отменяем обновление…");
  void control("cancel");
};
document.addEventListener("alladin-screen", () => visibility(!document.hidden));
document.addEventListener("visibilitychange", () => visibility(!document.hidden));
window.addEventListener("pagehide", () => visibility(false));
window.addEventListener("pageshow", () => visibility(!document.hidden));
visibility(!document.hidden);
