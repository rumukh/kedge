// What the tea shop has to know. All money is in cents.

/** For 100 g. */
export const teas = {
  Assam: 790,
  Darjeeling: 950,
  "Earl Grey": 820,
  Genmaicha: 880,
  Jasmine: 990,
  Lapsang: 1040,
  Rooibos: 560,
  Sencha: 920,
};

/** The tax on tea in percent, and what the first kilogram costs to send. */
export const countries = {
  Austria: { tax: 10, shipping: 690 },
  Belgium: { tax: 6, shipping: 690 },
  France: { tax: 5.5, shipping: 790 },
  Germany: { tax: 7, shipping: 390 },
  Iceland: { tax: 11, shipping: 1490 },
  Italy: { tax: 10, shipping: 850 },
  Norway: { tax: 15, shipping: 1290 },
  Poland: { tax: 5, shipping: 590 },
};

/** Large bags are cheaper. */
export function price(tea, grams) {
  const share = grams >= 1000 ? 0.8 : grams >= 250 ? 0.9 : 1;
  return Math.round((teas[tea] * grams * share) / 100);
}

export function tax(country, cents) {
  const { tax } = countries[country];
  return Math.round((cents * tax) / (100 + tax));
}

/** Free from 60 euros on. */
export function shipping(country, grams, cents) {
  if (cents >= 6000) return 0;
  return countries[country].shipping + 200 * Math.max(0, Math.ceil(grams / 1000) - 1);
}

/** Finds a tea even if one letter is wrong, missing or too much. */
export function find(text) {
  const wanted = text.toLowerCase();
  return Object.keys(teas).filter((tea) => distance(tea.toLowerCase(), wanted) <= 1);
}

export function refund(bags, cents, back) {
  return Math.round((cents * Math.min(back, bags)) / bags);
}

function distance(a, b) {
  let last = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const row = [i];
    for (let j = 1; j <= b.length; j++) {
      row[j] = Math.min(last[j] + 1, row[j - 1] + 1, last[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
    }
    last = row;
  }
  return last[b.length];
}