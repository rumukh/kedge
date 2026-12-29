import assert from "node:assert/strict";
import { countries, find, price, refund, shipping, tax, teas } from "../shop.js";

const tests = [];
const test = (name, run) => tests.push({ name, run });

for (const tea of Object.keys(teas)) {
  for (const grams of [50, 100, 200, 250, 500, 1000]) {
    test(`price of ${grams} g ${tea}`, () => {
      const [small, now] = [(teas[tea] * grams) / 100, price(tea, grams)];
      assert.equal(now, Math.round(grams < 250 ? small : grams < 1000 ? small * 0.9 : small * 0.8));
    });
  }
}
for (const country of Object.keys(countries)) {
  for (const cents of [990, 1450, 2900, 5999, 6000, 12500]) {
    test(`tax on ${euros(cents)} in ${country}`, () => {
      const net = cents - tax(country, cents);
      assert.ok(Math.abs(net * (1 + countries[country].tax / 100) - cents) < 1);
    });
  }
  for (const grams of [100, 500, 1000, 1500, 2000, 4000]) {
    test(`${grams} g to ${country}`, () => {
      assert.equal(shipping(country, grams, 6000), 0);
      const more = shipping(country, grams, 5999) - shipping(country, 100, 5999);
      assert.equal(more, grams > 3000 ? 600 : grams > 1000 ? 200 : 0);
    });
  }
}
for (const tea of Object.keys(teas)) {
  const typos = [tea, tea.toUpperCase(), tea.slice(1), tea.slice(0, -1), `${tea}s`, `x${tea.slice(1)}`];
  for (const typo of typos) test(`search for "${typo}"`, () => assert.deepEqual(find(typo), [tea]));
}
for (const bags of [1, 2, 3, 4, 5, 6, 8, 10]) {
  for (const back of [0, 1, 2, 3, 5, 10]) {
    test(`refund for ${back} of ${bags}`, () => {
      const all = bags * 870;
      assert.equal(refund(bags, all, back), Math.min(back, bags) * 870);
    });
  }
}

function euros(cents) {
  return `€${(cents / 100).toFixed(2)}`;
}

export default tests;