const {test}=require("node:test");
const assert=require("node:assert/strict");

test("Копейки и проценты не округляются на границе JS",async ()=>{
  const {minor}=await import("../dist/portfolio.js");
  const {money,pct,utc}=await import("../dist/format.js");
  assert.equal(minor("−90071992547409,93"),"-9007199254740993");
  assert.equal(money("9007199254740993").replace(/\s/g,""),"90071992547409,93₽");
  assert.equal(minor("0.1"),"10");
  assert.equal(minor("-0,05"),"-5");
  assert.equal(money(null),"Нет данных");
  assert.equal(pct(5),"0,05 %");
  assert.equal(utc(1775561700),"07.04.2026 11:35:00 UTC");
  for(const s of ["","0.001","1,0,0","1e4","2."]) assert.throws(()=>minor(s));
});
