// What the author's code has besides what it imports: `fetch`, `console`, and functions that would
// need data about languages.

import { wish, write } from "sepulkit:live";
import { clean } from "sepulkit:parts";

/** From the engine, because JavaScript has no way to do this. */
const { toBase64, fromBase64, takeBreak } = globalThis.sepulkitNative;
delete globalThis.sepulkitNative;

export { toBase64 };
/** The time until the engine stops the code begins again. Only for tests. */
export { takeBreak };

/**
 * The user has agreed to the source of an extension, so no text becomes code later. Each function also
 * leads to its maker, so it isn't enough to take away the names of these.
 */
function makeNothing() {
  throw new EvalError("Extensions can't make code while they run.");
}
for (const made of [function () {}, async () => {}, function* () {}, async function* () {}]) {
  const kind = Object.getPrototypeOf(made);
  Object.defineProperty(kind, "constructor", {
    value: makeNothing,
    writable: false,
    configurable: false,
  });
}
// So that `instanceof Function` still works.
makeNothing.prototype = Function.prototype;
for (const name of ["eval", "Function"]) {
  Object.defineProperty(globalThis, name, {
    value: makeNothing,
    writable: false,
    configurable: false,
  });
}

globalThis.console = {
  debug: write,
  error: write,
  info: write,
  log: write,
  warn: write,
};

/** The host sends `text`, or `base64` if the body isn't text. */
function responseOf({ status, headers, text, base64 }) {
  const all = new Map(Object.entries(headers ?? {}));
  const body = () => text ?? fromBase64(base64 ?? "");
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: (name) => all.get(String(name).toLowerCase()) ?? null },
    text: async () => body(),
    json: async () => {
      try {
        return JSON.parse(body());
      } catch {
        const start = body().slice(0, 200);
        throw new SyntaxError(`The answer (status ${status}) isn't JSON. It starts with: ${start}`);
      }
    },
    base64: async () => base64 ?? toBase64(text ?? ""),
  };
}

globalThis.fetch = async (url, { method = "GET", headers = {}, body, seconds } = {}) => {
  const texts = Object.entries(headers).map(([name, value]) => [name, clean(value)]);
  const want = {
    want: "fetch",
    url: String(url),
    method: String(method).toUpperCase(),
    headers: Object.fromEntries(texts),
    body: body === undefined || body === null ? undefined : clean(body),
    seconds,
  };
  return responseOf(await wish(want));
};

// The engine has no data about languages. Without it, these would return something, only not the
// right thing: `"ä".localeCompare("z")` would say that ä comes last.

const withoutAccents = (text) => text.normalize("NFD").replace(/\p{M}/gu, "");
const byCode = (a, b) => (a < b ? -1 : a > b ? 1 : 0);

function byNumbers(a, b) {
  const split = (text) => text.split(/(\d+)/);
  const [left, right] = [split(a), split(b)];
  for (let index = 0; index < Math.min(left.length, right.length); index += 1) {
    const isNumber = index % 2 === 1;
    const order = isNumber
      ? Number(left[index]) - Number(right[index])
      : byCode(left[index], right[index]);
    if (order !== 0) return order;
  }
  return left.length - right.length;
}

/** First by letters, then by accents, and then by case. That's right for many languages. */
function compare(a, b, { numeric = false, sensitivity = "variant" } = {}) {
  const order = numeric ? byNumbers : byCode;
  const letters = (text) => withoutAccents(text).toLowerCase();
  const byLetters = order(letters(a), letters(b));
  if (byLetters !== 0 || sensitivity === "base") return Math.sign(byLetters);
  const byAccents = byCode(a.toLowerCase(), b.toLowerCase());
  if (byAccents !== 0 || sensitivity === "accent") return byAccents;
  // Small letters come first.
  return -byCode(a.normalize("NFC"), b.normalize("NFC"));
}

function formatNumber(number, options = {}) {
  const { style, minimumFractionDigits: least = 0 } = options;
  const most = options.maximumFractionDigits ?? Math.max(least, style === "percent" ? 0 : 3);
  if (style !== undefined && style !== "decimal" && style !== "percent") {
    throw new RangeError(
      `Extensions have no data about languages, so toLocaleString() doesn't know the style ` +
        `"${style}".`,
    );
  }
  if (!Number.isFinite(number)) return String(number);
  const digits = (style === "percent" ? number * 100 : number).toFixed(most);
  let [whole, fraction = ""] = digits.split(".");
  while (fraction.length > least && fraction.endsWith("0")) fraction = fraction.slice(0, -1);
  whole = whole.replace(/\B(?=(\d{3})+$)/g, ",");
  return (fraction ? `${whole}.${fraction}` : whole) + (style === "percent" ? "%" : "");
}

const two = (number) => String(number).padStart(2, "0");

/** The parts of a date in the user's time zone, or in UTC. */
function partsOf(date, { timeZone } = {}) {
  if (Number.isNaN(date.getTime())) return undefined;
  if (timeZone !== undefined && timeZone !== "UTC") {
    throw new RangeError(
      `Extensions have no data about time zones. They know the one of the user, and "UTC", but not ` +
        `"${timeZone}".`,
    );
  }
  const utc = timeZone === "UTC" ? "UTC" : "";
  const get = (what) => date[`get${utc}${what}`]();
  return {
    day: `${get("FullYear")}-${two(get("Month") + 1)}-${two(get("Date"))}`,
    time: `${two(get("Hours"))}:${two(get("Minutes"))}`,
  };
}

const dateMethod = (format) =>
  function (_, options) {
    const parts = partsOf(this, options);
    return parts ? format(parts) : "Invalid Date";
  };

function replace(owner, methods) {
  for (const [name, value] of Object.entries(methods)) {
    Object.defineProperty(owner.prototype, name, { value, writable: true, configurable: true });
  }
}

replace(String, {
  localeCompare(other, _, options) {
    return compare(String(this), String(other), options);
  },
  toLocaleLowerCase() {
    return String(this).toLowerCase();
  },
  toLocaleUpperCase() {
    return String(this).toUpperCase();
  },
});
replace(Number, {
  toLocaleString(_, options) {
    return formatNumber(Number(this), options);
  },
});
replace(BigInt, {
  toLocaleString() {
    return this.toString().replace(/\B(?=(\d{3})+$)/g, ",");
  },
});
replace(Date, {
  toLocaleString: dateMethod(({ day, time }) => `${day} ${time}`),
  toLocaleDateString: dateMethod(({ day }) => day),
  toLocaleTimeString: dateMethod(({ time }) => time),
});
