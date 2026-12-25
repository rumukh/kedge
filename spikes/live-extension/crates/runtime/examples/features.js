// What works in the engine. Runs in Node as well, to compare: node features.js

const has = (path) => () => path.split(".").reduce((object, name) => object[name], globalThis) !== undefined;
const parses = (code) => () => (new Function(code), true);
const runs = (code) => () => new Function(`return ${code}`)();

const features = {
  "Syntax": {
    "class private members and static blocks": runs("(() => { class A { #x = 1; static y; static { A.y = 2; } get x() { return this.#x; } } return new A().x + A.y === 3; })()"),
    "logical assignment, ??, ?.": runs("(() => { let a = null; a ??= 1; return a?.b === undefined && a === 1; })()"),
    "async generators, for await": parses("async function* f() { yield 1; } async () => { for await (const x of f()); }"),
    "using (explicit resource management)": parses("{ using x = null; }"),
    "await using": parses("async () => { await using x = null; }"),
    "decorators": parses("const d = () => {}; class A { @d m() {} }"),
    "RegExp v flag": runs("new RegExp('[\\\\p{L}--[a-z]]', 'v').test('A')"),
    "RegExp lookbehind, named groups": runs("'a1'.match(/(?<=a)(?<n>\\d)/).groups.n === '1'"),
    "RegExp duplicate named groups": runs("new RegExp('(?<y>a)|(?<y>b)').test('b')"),
    "RegExp modifiers (?i:)": runs("new RegExp('(?i:a)b').test('Ab')"),
  },
  "ECMAScript library": {
    "Array: toSorted, with, findLast": has("Array.prototype.toSorted"),
    "Array.fromAsync": has("Array.fromAsync"),
    "Object.groupBy, Map.groupBy": has("Map.groupBy"),
    "Set: union, difference...": has("Set.prototype.union"),
    "Iterator helpers: map, take...": has("Iterator.prototype.take"),
    "Iterator.concat": has("Iterator.concat"),
    "Promise.withResolvers": has("Promise.withResolvers"),
    "Promise.try": has("Promise.try"),
    "Map.getOrInsert": has("Map.prototype.getOrInsert"),
    "String.isWellFormed": has("String.prototype.isWellFormed"),
    "RegExp.escape": has("RegExp.escape"),
    "Error.isError": has("Error.isError"),
    "Error cause": runs("new Error('a', { cause: 1 }).cause === 1"),
    "Math.sumPrecise": has("Math.sumPrecise"),
    "Float16Array": has("Float16Array"),
    "ArrayBuffer.transfer, resizable": has("ArrayBuffer.prototype.transfer"),
    "Uint8Array.toBase64, fromHex": has("Uint8Array.fromBase64"),
    "JSON.rawJSON": has("JSON.rawJSON"),
    "Symbol.dispose, DisposableStack": has("DisposableStack"),
    "WeakRef, FinalizationRegistry": has("FinalizationRegistry"),
    "Atomics, SharedArrayBuffer": has("SharedArrayBuffer"),
    "Temporal": has("Temporal"),
    "Intl": has("Intl.NumberFormat"),
  },
  "Results that depend on a language": {
    "(1234.5).toLocaleString('en-US') is 1,234.5": runs("(1234.5).toLocaleString('en-US') === '1,234.5'"),
    "(1234.5).toLocaleString('de-DE') is 1.234,5": runs("(1234.5).toLocaleString('de-DE') === '1.234,5'"),
    "Date.toLocaleDateString('de-DE') is 2.1.2026": runs("new Date(2026, 0, 2).toLocaleDateString('de-DE') === '2.1.2026'"),
    "'ä' sorts before 'z' with localeCompare": runs("'ä'.localeCompare('z') < 0"),
    "'a'.localeCompare('B') ignores case first": runs("'a'.localeCompare('B') < 0"),
    "item 10 after item 9 with { numeric: true }": runs("'item 10'.localeCompare('item 9', 'en', { numeric: true }) > 0"),
  },
  "From browsers and Node, not ECMAScript": {
    "setTimeout, setInterval": has("setTimeout"),
    "queueMicrotask": has("queueMicrotask"),
    "structuredClone": has("structuredClone"),
    "fetch": has("fetch"),
    "URL, URLSearchParams": has("URL"),
    "TextEncoder, TextDecoder": has("TextEncoder"),
    "atob, btoa": has("btoa"),
    "AbortController": has("AbortController"),
    "crypto.randomUUID": has("crypto.randomUUID"),
    "performance.now": has("performance.now"),
    "EventTarget": has("EventTarget"),
    "WebAssembly": has("WebAssembly"),
    "Worker": has("Worker"),
    "process, require, Buffer": has("process"),
    "std, os (QuickJS's own system access)": () => globalThis.std !== undefined || globalThis.os !== undefined,
  },
};

const out = typeof print === "function" ? print : console.log;
for (const [group, entries] of Object.entries(features)) {
  out(`\n${group}`);
  for (const [name, works] of Object.entries(entries)) {
    let result;
    try {
      result = works() ? "yes" : "NO";
    } catch (error) {
      result = `NO  (${error.name})`;
    }
    out(`  ${name.padEnd(48)} ${result}`);
  }
}
