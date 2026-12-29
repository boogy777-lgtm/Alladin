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
declare const __TAURI__: {
  core: { invoke(command: "load_demo", args: { action: Action }): Promise<Card | null> }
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
  const buttons = document.querySelectorAll("button");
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
void load("open");
