// How long typical work takes, in milliseconds. Runs in Node as well: node speed.js

const out = typeof print === "function" ? print : console.log;
const words = Array.from({ length: 20_000 }, (_, i) => `word ${(i * 7919) % 20_011}`);
const items = words.map((title, id) => ({ id, title, done: id % 3 === 0, tags: ["a", "b"] }));
const json = JSON.stringify(items);
const long = words.join(" ");

const work = {
  "loop with 10 million additions": () => {
    let sum = 0;
    for (let i = 0; i < 10_000_000; i++) sum += i;
    return sum;
  },
  "filter, map, reduce over 20k objects": () =>
    items.filter((item) => item.done).map((item) => item.title.length).reduce((a, b) => a + b, 0),
  "sort 20k strings": () => words.toSorted(),
  "sort 20k objects with a comparator": () => items.toSorted((a, b) => (a.title < b.title ? -1 : 1)),
  "group 20k objects in a Map": () => Map.groupBy(items, (item) => item.title.length),
  "parse 1.3 MB of JSON": () => JSON.parse(json),
  "write 1.3 MB of JSON": () => JSON.stringify(items),
  "regex over 200 kB of text": () => [...long.matchAll(/\bword (\d+)7\b/g)].length,
  "build a 200 kB string": () => {
    let text = "";
    for (const word of words) text += word;
    return text.length;
  },
};

for (const [name, run] of Object.entries(work)) {
  const times = [];
  for (let i = 0; i < 7; i++) {
    const start = performance.now();
    run();
    times.push(performance.now() - start);
  }
  out(`${name.padEnd(40)} ${times.sort((a, b) => a - b)[3].toFixed(2).padStart(9)}`);
}
