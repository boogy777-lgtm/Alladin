import type {Side} from "./contract.js";

export const sides: Record<Side,string> = {
  hold:"Сохранить", long:"Лонг", short:"Шорт", close:"Выйти в ноль",
};

export function esc(v:unknown):string {
  return String(v).replace(/&/g, "&amp;").replace(/</g, "&lt;")
    .replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
}

function hundredths(n:bigint, signed=false) {
  const magnitude = n < 0n ? -n : n;
  const sign = n < 0n ? "−" : signed && n > 0n ? "+" : "";
  return sign + (magnitude / 100n).toLocaleString("ru-RU") + "," +
    String(magnitude % 100n).padStart(2,"0");
}

export function money(v:string|null, signed=false):string {
  return v === null ? "Нет данных" : hundredths(BigInt(v),signed) + " ₽";
}

export function pct(bps:number):string {
  return hundredths(BigInt(bps)).replace(/,00$/, "") + " %";
}

export function utc(seconds:number):string {
  const iso = new Date(seconds * 1000).toISOString();
  return iso.slice(8,10)+"."+iso.slice(5,7)+"."+iso.slice(0,4)+" "+iso.slice(11,19)+" UTC";
}
