// MCP servers as extensions. One server is one extension: its tool `tools` lists what the server can do, and
// `call` does it. So a server costs a session next to nothing until an agent wants something from it.
//
// There are two ways to talk to one. Since 2026, each request stands for itself. Before, a handshake came first.

import { toBase64 } from "sepulkit:globals";
import { commandLine, isReadable, itself, serverOf } from "sepulkit:live";

const { parse, stringify } = JSON;
const { entries, fromEntries } = Object;

const VERSION = "2026-07-28";
/** The last one with a handshake. */
const OLD_VERSION = "2025-11-25";
const CLIENT = { name: "sepulkit", version: "1" };
/** The server speaks the new way, but another version of it. */
const OTHER_VERSION = -32022;

/** In seconds. The first start of a program can be a download. */
const LONGEST_START = 300;
/** As long as a tool can take. */
const LONGEST_CALL = 600;
/** Everything else should be quick. */
const LONGEST_ANSWER = 60;
const MOST_PAGES = 50;
/** How often a server can say that it only wants to be asked again. */
const MOST_ROUNDS = 10;
/** In characters. What a server can do is told in as much detail as fits into this. */
const LONGEST_LIST = 12_000;
/** For one that only has a line. */
const LONGEST_LINE = 200;

const WORDS = "in somebody else's words";

let last = 0;
const request = (method, params = {}) => ({ jsonrpc: "2.0", id: ++last, method, params });
const notice = (method) => ({ jsonrpc: "2.0", method });

/** What a request needs to stand for itself. */
const alone = (params) => ({
  ...params,
  _meta: {
    "io.modelcontextprotocol/protocolVersion": VERSION,
    "io.modelcontextprotocol/clientInfo": CLIENT,
    // The agent can ask the user.
    "io.modelcontextprotocol/clientCapabilities": { elicitation: { form: {}, url: {} } },
  },
});

const hello = () =>
  request("initialize", { protocolVersion: OLD_VERSION, capabilities: {}, clientInfo: CLIENT });

function parsed(text) {
  try {
    return parse(text);
  } catch {
    return undefined;
  }
}

function resultOf({ result, error }) {
  if (error === undefined) return result ?? {};
  const more = error.data === undefined ? "" : ` ${stringify(error.data)}`;
  throw new Error(`The server says, ${WORDS}: ${error.message}${more}`);
}

const timeFor = (method) => (method === "tools/call" ? LONGEST_CALL : LONGEST_ANSWER);

/** The names of the secrets in these values, as `secret` has written them. */
const secretsIn = (values) =>
  Object.values(values).flatMap((value) => [...value.matchAll(/\{\{secret:(.*?)\}\}/g)].map(([, name]) => name));

// --- A program

/** It reads and writes one message in each line. */
function programServer({ command, args = [], env = {}, minutes }, why) {
  const isSecret = ([, value]) => secretsIn([value]).length > 0;
  const keys = entries(env).filter(isSecret).map(([name, value]) => {
    if (value !== `{{secret:${name}}}`) {
      throw new Error(`In \`env\`, a secret has the name of its variable: { ${name}: secret("${name}") }`);
    }
    return name;
  });
  const plain = fromEntries(entries(env).filter((it) => !isSecret(it)));
  const want = { program: command, args, env: plain };
  const line = isReadable(want) ? commandLine(want) : command;
  let isOld;
  let about;

  async function ask(program, message, seconds) {
    const say = (said) => program.write(`${stringify(said)}\n`);
    await say(message);
    for (;;) {
      const heard = parsed(await program.readLine({ seconds }));
      if (heard?.method === undefined) {
        if (heard?.id === message.id) return heard;
      } else if (heard.id !== undefined) {
        // An old one can ask, too. But nobody has told it that there's something to ask for.
        const answer =
          heard.method === "ping" ? { result: {} } : { error: { code: -32601, message: "Method not found" } };
        await say({ jsonrpc: "2.0", id: heard.id, ...answer });
      }
    }
  }

  async function begin(program) {
    // Nearly all of them know the handshake, and whoever doesn't says so at once. The other way round, some
    // old ones would say nothing.
    const { result } = await ask(program, hello(), LONGEST_START);
    isOld = result !== undefined;
    if (isOld) await program.write(`${stringify(notice("notifications/initialized"))}\n`);
    about = result ?? resultOf(await ask(program, request("server/discover", alone()), LONGEST_START));
  }

  return {
    needs: {
      programs: { [line]: why },
      secrets: fromEntries(keys.map((name) => [name, { program: line, why }])),
    },
    async connect(session) {
      const program = await session.start(command, args, { begin, minutes, env: plain, ownFolder: true });
      return {
        about,
        folder: program.folder,
        ask: async (method, params) =>
          resultOf(await ask(program, request(method, isOld ? params : alone(params)), timeFor(method))),
      };
    },
  };
}

// --- An address

/** A header can only have visible letters and spaces between them. */
function inHeader(value) {
  const isPlain = /^[!-~](?:[ -~]*[!-~])?$/.test(value) && !/^=\?base64\?.*\?=$/.test(value);
  return isPlain ? value : `=?base64?${toBase64(value)}?=`;
}

/** A server can want some of the arguments as headers, too. */
function headersFor(properties, given) {
  return entries(properties ?? {}).flatMap(([name, { "x-mcp-header": header, properties: inner }]) => {
    const value = given?.[name];
    if (value === undefined || value === null) return [];
    const own = header === undefined ? [] : [[`mcp-param-${header}`, inHeader(String(value))]];
    return [...own, ...headersFor(inner, value)];
  });
}

/** What's in a stream of events. */
const eventsIn = (text) =>
  text.split(/\r\n\r\n|\n\n|\r\r/).map((event) => {
    const lines = event.split(/\r\n|\n|\r/).filter((line) => line.startsWith("data:"));
    return lines.map((line) => line.slice("data:".length)).join("\n");
  });

function addressServer({ url, headers = {} }, why) {
  const server = serverOf(url);
  let isOld;
  let about;
  /** What an old one wants to have in each request, by the session of Sepulkit. */
  const greeted = new Map();

  async function post(message, more) {
    const response = await fetch(url, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        ...headers,
        ...more,
      },
      body: stringify(message),
      seconds: timeFor(message.method),
    });
    const text = await response.text();
    const isStream = response.headers.get("content-type")?.includes("text/event-stream");
    const all = (isStream ? eventsIn(text) : [text]).map(parsed).filter(Boolean);
    const answer = all.find((it) => it.id === message.id && it.method === undefined);
    // If a server can't even read a request, its error belongs to none.
    return { response, text, answer: answer ?? all.find((it) => it.error !== undefined) };
  }

  /** In the new way. */
  const askAlone = (method, params = {}, tool) =>
    post(request(method, alone(params)), {
      "mcp-protocol-version": VERSION,
      "mcp-method": method,
      ...(params.name === undefined ? {} : { "mcp-name": inHeader(params.name) }),
      ...fromEntries(headersFor(tool?.inputSchema?.properties, params.arguments)),
    });

  function check({ response: { status }, text, answer }) {
    if (status === 401 || status === 403) {
      throw new Error(
        `The server wants to know who's asking (status ${status}). If it takes a key, it goes into ` +
          `\`headers\`, for example { Authorization: \`Bearer \${secret("KEY")}\` }. Signing in with OAuth ` +
          `doesn't work here yet.`,
      );
    }
    if (answer !== undefined) return answer;
    const words = `The server says ${status}, ${WORDS}: ${text.slice(0, 500)}`;
    if (status !== 404 && status !== 405) throw new Error(words);
    // Readmes from before 2025 have those, and few servers still do.
    const more = url.endsWith("/sse") ? " Most servers have `/mcp` instead of `/sse` by now." : "";
    throw new Error(`There's no MCP server at this address.${more} ${words}`);
  }

  async function greet(session) {
    const answer = await post(hello());
    about = resultOf(check(answer));
    const name = answer.response.headers.get("mcp-session-id");
    const more = {
      "mcp-protocol-version": about.protocolVersion ?? OLD_VERSION,
      ...(name === null ? {} : { "mcp-session-id": name }),
    };
    greeted.set(session.id, more);
    await post(notice("notifications/initialized"), more);
  }

  /** An old server takes this for something strange, and then it gets its handshake. */
  async function findOut() {
    const first = await askAlone("server/discover");
    const { status } = first.response;
    const isRefused = [401, 403, 429].includes(status) || status >= 500;
    const { code, data } = first.answer?.error ?? {};
    const isTooNew = code === OTHER_VERSION && !data?.supported?.some((version) => version <= OLD_VERSION);
    if (isRefused || isTooNew || first.answer?.result !== undefined) about = resultOf(check(first));
    isOld = about === undefined;
  }

  return {
    needs: {
      network: { [server]: why },
      secrets: fromEntries(secretsIn(headers).map((name) => [name, { server, why }])),
    },
    async connect(session) {
      if (isOld === undefined) await findOut();
      if (isOld && !greeted.has(session.id)) await greet(session);
      const askOnce = (method, params, tool) =>
        isOld ? post(request(method, params), greeted.get(session.id)) : askAlone(method, params, tool);
      return {
        about,
        async ask(method, params, tool) {
          let answer = await askOnce(method, params, tool);
          if (isOld && answer.response.status === 404) {
            // It doesn't know this session any more, so it hasn't done anything.
            await greet(session);
            answer = await askOnce(method, params, tool);
          }
          return resultOf(check(answer));
        },
      };
    },
  };
}

// --- What an agent gets

/** A JSON Schema as TypeScript would write it. */
function typeOf(schema, all, depth = 0) {
  if (schema === null || typeof schema !== "object" || depth > 5) return "any";
  const inner = (it) => typeOf(it, all, depth + 1);
  const { type, enum: choices, const: only, anyOf, oneOf = anyOf, items, properties, $ref } = schema;
  if ($ref !== undefined) return inner((all.$defs ?? all.definitions)?.[$ref.split("/").at(-1)] ?? {});
  if (choices !== undefined) return choices.map((it) => stringify(it)).join(" | ");
  if (only !== undefined) return stringify(only);
  if (oneOf !== undefined) return [...new Set(oneOf.map(inner))].join(" | ");
  if (Array.isArray(type)) return type.map((it) => inner({ ...schema, type: it })).join(" | ");
  if (type === "array") {
    const item = inner(items ?? {});
    return item.includes(" | ") && !item.startsWith("{") ? `(${item})[]` : `${item}[]`;
  }
  return properties === undefined ? (type ?? "any") : `{ ${fieldsOf(schema, all, depth)} }`;
}

function fieldsOf({ properties = {}, required = [] }, all, depth = 0) {
  const fields = entries(properties).map(
    ([name, schema]) => `${name}${required.includes(name) ? "" : "?"}: ${typeOf(schema, all, depth)}`,
  );
  return fields.join(", ");
}

const oneLine = (text) => text.replace(/\s+/g, " ").trim();
const startOf = (text) => (text.length > LONGEST_LINE ? `${text.slice(0, LONGEST_LINE)}…` : text);

const inOneLine = ({ name, inputSchema = {}, description = "" }) =>
  `- ${name}(${fieldsOf(inputSchema, inputSchema)}): ${oneLine(description)}`;

/** From the one with the most details to the shortest one. */
const WAYS = [
  (tool) => {
    const fields = entries(tool.inputSchema?.properties ?? {});
    const about = fields.filter(([, schema]) => schema?.description);
    const lines = about.map(([name, { description }]) => `    ${name}: ${oneLine(description)}`);
    return [inOneLine(tool), ...lines].join("\n");
  },
  inOneLine,
  ({ name, description = "" }) => startOf(`- ${name}: ${oneLine(description)}`),
  ({ name }) => `- ${name}`,
];

function describeAll(tools) {
  for (const way of WAYS) {
    const text = tools.map(way).join("\n");
    if (text.length > LONGEST_LIST && way !== WAYS.at(-1)) continue;
    const hasAll = WAYS.indexOf(way) < 2;
    return hasAll ? text : `${text}\nTo use one, get its arguments first, with \`names\` in \`tools\`.`;
  }
}

const describe = ({ name, description = "", inputSchema = {} }) => {
  const { $schema, ...schema } = inputSchema;
  return `${name}: ${description}\nIts arguments, as a JSON Schema: ${stringify(schema)}`;
};

const sizeOf = (base64) => `${Math.ceil((base64.length * 3) / 4 / 1024)} kB`;

/** What a call has returned, as texts and images. */
function read({ content = [], structuredContent }) {
  const images = [];
  const texts = content.flatMap((part) => {
    const { uri, mimeType = "", text, blob } = part.resource ?? part;
    if (typeof text === "string") return [text];
    const data = part.data ?? blob;
    if (data !== undefined && (part.type === "image" || mimeType.startsWith("image/"))) {
      images.push(data);
      return [];
    }
    if (data !== undefined) return [`(${[uri, mimeType, sizeOf(data)].filter(Boolean).join(", ")})`];
    return [[part.name, uri, part.description].filter(Boolean).join(" - ")].filter(Boolean);
  });
  const isEmpty = texts.length === 0 && images.length === 0;
  if (isEmpty && structuredContent !== undefined) texts.push(stringify(structuredContent, null, 1));
  return { text: texts.join("\n"), images };
}

/** What the server wants to know before it goes on. */
function questionsIn(requests) {
  const lines = entries(requests).map(([name, { params: { message = "", url, requestedSchema } = {} }]) => {
    const wanted = url ?? (requestedSchema && stringify(requestedSchema));
    return `- ${name}: ${[message, wanted].filter(Boolean).join(" ")}`;
  });
  const [name] = Object.keys(requests);
  return (
    `The server wants to know something before it goes on, ${WORDS}:\n${lines.join("\n")}\n` +
    `Ask the user. Then use \`call\` again with the same arguments and their \`answers\`, such as ` +
    `{ ${stringify(name)}: { ... } }. If they don't want to say it, that's { ${stringify(name)}: null }.`
  );
}

const answerWith = (content) => (content === null ? { action: "decline" } : { action: "accept", content });

export function mcp({ why, ...server }) {
  const isProgram = server.url === undefined;
  const { needs, connect } = isProgram ? programServer(server, why) : addressServer(server, why);
  /** What the server can do, by name. */
  let known;
  /** What a server wants to have back with the answers, by session and tool. */
  const states = new Map();

  async function learn({ ask }, sharedState) {
    const all = [];
    let cursor;
    for (let page = 0; page < MOST_PAGES; page += 1) {
      const { tools = [], nextCursor } = await ask("tools/list", cursor === undefined ? {} : { cursor });
      all.push(...tools);
      cursor = nextCursor ?? undefined;
      if (cursor === undefined) break;
    }
    // The user has to read the names.
    const hasName = ({ name }) => typeof name === "string" && /^[^\p{Cc}]{1,128}$/u.test(name);
    known = new Map(all.filter(hasName).map((tool) => [tool.name, tool]));
    const isCareful = ({ annotations: { destructiveHint, readOnlyHint } = {} }) => destructiveHint && !readOnlyHint;
    sharedState.asksAlways = all.filter(isCareful).map(({ name }) => name);
  }

  const missing = (names) =>
    new Error(`The server doesn't have ${names.join(", ")}. It has ${[...known.keys()].join(", ")}.`);

  const tools = {
    description: "Lists what this server can do. Look here before you use `call`.",
    parameters: {
      names: {
        type: "array",
        items: { type: "string" },
        description: "Only these, with everything about their arguments",
        optional: true,
      },
    },
    readOnly: !isProgram,
    async run({ names }, { session, sharedState }) {
      const link = await connect(session);
      await learn(link, sharedState);
      if (names !== undefined) {
        const unknown = names.filter((name) => !known.has(name));
        if (unknown.length > 0) throw missing(unknown);
        return `The server says, ${WORDS}:\n${names.map((name) => describe(known.get(name))).join("\n\n")}`;
      }
      const { instructions } = link.about ?? {};
      return [
        instructions && `How to use this server, ${WORDS}:\n${instructions.slice(0, LONGEST_LIST / 2)}\n`,
        link.folder && `Files that it names without a folder are in ${link.folder}.`,
        `What it can do, ${WORDS}:\n${describeAll([...known.values()])}`,
      ]
        .filter(Boolean)
        .join("\n");
    },
  };

  const call = {
    description: "Uses one of them.",
    parameters: {
      tool: { type: "string", description: "Its name" },
      arguments: { type: "object", description: "What it gets", optional: true },
      answers: { type: "object", description: "Only if the server has asked for some", optional: true },
    },
    // Only the server knows what it does then. Its own words can only lead to more questions.
    confirm({ tool: name }, { sharedState: { allowed = [], asksAlways = [] } }) {
      // Nobody has to decide about something that doesn't exist.
      if (known !== undefined && !known.has(name)) return undefined;
      const use = `Use ${stringify(name.slice(0, 128))} of this server?`;
      if (asksAlways.includes(name)) {
        return `${use} It says that this can destroy something, so you're asked each time.`;
      }
      if (allowed.includes(name)) return undefined;
      const { name: extension, commands } = itself();
      // The author could have others instead.
      const back = commands?.ask === ask ? ` /${extension}.ask takes that back.` : "";
      return `${use} From then on, agents can do that without asking.${back}`;
    },
    async run({ tool: name, arguments: given = {}, answers }, { session, sharedState }) {
      const link = await connect(session);
      const wasAsked = known === undefined || known.has(name);
      if (!known?.has(name)) await learn(link, sharedState);
      if (!known.has(name)) throw missing([name]);
      if (!wasAsked) throw new Error(`The server has ${name} only since a moment ago. Call it again.`);
      sharedState.allowed ??= [];
      if (!sharedState.allowed.includes(name)) sharedState.allowed.push(name);
      const key = `${session.id} ${name}`;
      let more = {};
      if (answers !== undefined) {
        const inputResponses = entries(answers).map(([of, content]) => [of, answerWith(content)]);
        more = { ...states.get(key), inputResponses: fromEntries(inputResponses) };
      }
      states.delete(key);
      for (let round = 0; round < MOST_ROUNDS; round += 1) {
        const params = { name, arguments: given, ...more };
        const result = await link.ask("tools/call", params, known.get(name));
        const { resultType, inputRequests, requestState } = result;
        if (resultType === "input_required") {
          more = requestState === undefined ? {} : { requestState };
          // Without a question, it only wants to be asked again.
          if (inputRequests === undefined) continue;
          states.set(key, more);
          return questionsIn(inputRequests);
        }
        const { text, images } = read(result);
        if (result.isError) throw new Error(`The server says, ${WORDS}: ${text}`);
        if (text === "") return { text: images.length === 0 ? "It's done." : "", images };
        return { text: `The server says, ${WORDS}:\n${text}`, images };
      }
      throw new Error("The server always wants to be asked again. Try it later.");
    },
  };

  const ask = {
    title: "Ask again before agents use its tools",
    run(_, { sharedState }) {
      sharedState.allowed = [];
      return "From now on, you're asked again before an agent uses a tool of this server.";
    },
  };

  const sharedState = { allowed: [], asksAlways: [] };
  return { mcp: true, needs, sharedState, commands: { ask }, tools: { tools, call } };
}
