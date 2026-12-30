// REQ-21. Копейки передаются десятичными целыми строками. Время в секундах
// UTC, ключи учебных срезов и числа лотов ограничены безопасным диапазоном JS.
export type Key = "SIM.A" | "SIM.B";
export type Side = "hold" | "long" | "short" | "close";
export type Status = "Allowed" | "Blocked" | "Unknown";
export type Settings = {
  enabled: boolean; initial: number; units: number; cash: string;
  buy: string; sell: string; slipBuy: string; slipSell: string; borrow: string;
  maxLots: number | null; collateral: string | null; marginBps: number | null;
  available: boolean | null; stressPrice: string;
};
export type Option = {
  side: Side; target: number; delta: number; expected: string; lossBps: number;
  es: string; change: string; required: string | null; status: Status;
  volume: Status; loan: Status; margin: Status;
  fee: string; slip: string; borrow: string; cost: string; stress: string;
  stressStatus: Status; results: string[];
};
type Prob = [number, number, number];
type Mix = {raw: Prob; calibrated: Prob | null; without_group: (Prob | null)[];
  without_level: Prob | null; without_wedge: Prob | null; weights: Prob};
export type Estimate = {target:"Reaction"|"Direction"|"FirstBoundary";counts:Prob;
  published:Prob|null; reason:string|null; explanation:string; base:Prob|null;
  groups:(Prob|null)[];duplicate_of:(number|null)[];candidates:(Mix|null)[]};
export type Fact = {batch:number;known:number;reaction:string;direction:string;path:string};
export type Bar = {end:number; ohlc:number[]; ema3:number|null; ema9:number|null}; // цены 10⁻⁶ ₽, EMA 10⁻¹² ₽
export type Market = {
  batch:number; decision:number; due:number; calendar:number; targets:Estimate[];
  evidence:{hour_end:number;hour_slope:number;previous_contacts:number;wedge:boolean;
    ema_touch:boolean|null;external_falling:boolean|null;negative_surprise:boolean|null;
    context:string}; // JSON context/2
  bars:Bar[]; zone:number[]; boundaries:number[]; // [низ,верх] в 10⁻⁶ ₽, ориентир от цены контакта
  versions:string; zoneRevision:number;
};
export type Progress = {
  stage:number; at:number; batch:number; fact:Fact|null; after:Bar[];
};
export type Card = {
  id:string; key:Key; revision:string; calculated:number; lots:number;
  settings:Settings; market:Market; value:string|null; options:Option[];
  cases:{batch:number;weight:number}[]; // срез исторического факта, вес в б.п.
};
export type Entry = {id:string; key:Key; lots:number; choice:Side; saved:number; stage:number};
export type View = {card:Card|null; progress:Progress|null; choice:Side|null; entries:Entry[]};
export type Request =
  | {op:"open"|"refresh"}
  | {op:"select";key:Key;lots:number}
  | {op:"apply";id:string;lots:number;settings:Settings}
  | {op:"save";id:string;choice:Side}
  | {op:"read"|"advance"|"restart";id:string};
