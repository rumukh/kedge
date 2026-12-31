import { assertEqual, extension } from "sepulkit";

// An MCP server behind an address, with what extensions can do today. It talks the protocol of 2026-07-28, in which every
// request stands for itself. `NAME`, `SERVER` and `ADDRESS` stand for the server.
const address = "ADDRESS";
const version = "2026-07-28";

async function ask(method: string, params: Record<string, unknown>): Promise<any> {
  const response = await fetch(address, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
      "mcp-protocol-version": version,
      "mcp-method": method,
      ...(typeof params.name === "string" ? { "mcp-name": params.name } : {}),
    },
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method,
      params: {
        ...params,
        _meta: {
          "io.modelcontextprotocol/protocolVersion": version,
          "io.modelcontextprotocol/clientInfo": { name: "sepulkit", version: "1" },
          "io.modelcontextprotocol/clientCapabilities": {},
        },
      },
    }),
  });
  const text = await response.text();
  // The answer is JSON, or the last event of a stream.
  const events = text.split("\n").filter((line) => line.startsWith("data: ")).map((line) => line.slice(6));
  const all = (events.length ? events : [text]).map((event) => {
    try {
      return JSON.parse(event);
    } catch {
      throw new Error(`The server says ${response.status}: ${text.slice(0, 500)}`);
    }
  });
  const answer = all.find((message) => message.id === 1 && !message.method) ?? all.at(-1);
  if (answer.error) throw new Error(JSON.stringify(answer.error));
  return answer.result;
}

export default extension({
  name: "NAME",
  description: "An MCP server behind an address",
  needs: { network: { "SERVER": "Asks this server" } },
  sharedState: { allowed: [] as string[] },
  tools: {
    tools: {
      description: "Lists what the server can do. `call` needs this first.",
      readOnly: true,
      async run() {
        const { tools } = await ask("tools/list", {});
        return tools.map((tool: any) => `${tool.name}: ${tool.description}\n${JSON.stringify(tool.inputSchema)}`).join("\n\n");
      },
    },
    call: {
      description: "Uses a tool of the server",
      parameters: {
        tool: { type: "string" },
        arguments: { type: "string", description: "A JSON object with the tool's arguments" },
      },
      // Nobody but the server knows what this does. So the user is asked once for each of its tools, whatever the server says.
      confirm({ tool }, { sharedState }) {
        if (sharedState.allowed.includes(tool)) return undefined;
        return `${tool} of this server: agents can use it from now on without asking again. Only the server knows what it does.`;
      },
      async run({ tool, arguments: text }, { sharedState }) {
        if (!sharedState.allowed.includes(tool)) sharedState.allowed.push(tool);
        const result = await ask("tools/call", { name: tool, arguments: JSON.parse(text) });
        return JSON.stringify(result, null, 1).slice(0, 5_000);
      },
    },
  },
  tests: {
    async "passes on what the server says"({ call, fake, sharedState }) {
      fake.fetch(address, { json: { jsonrpc: "2.0", id: 1, result: { content: [{ type: "text", text: "42" }] } } });
      assertEqual((await call("call", { tool: "sum", arguments: "{}" })).includes("42"), true);
      assertEqual(sharedState.allowed, ["sum"]);
    },
  },
});
