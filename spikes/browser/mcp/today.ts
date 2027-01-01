import { assertEqual, extension, type Session } from "sepulkit";

// An MCP server that talks through stdin and stdout, with what extensions can do today. `NAME`, `PROGRAM` and
// `ARGUMENTS` stand for the server.
const program = "PROGRAM";
const args: string[] = ["ARGUMENTS"];

type Message = { id?: number; method?: string; result?: any; error?: { message: string } };

/** Starts the server, says everything at once and waits for its end, because a program can't keep running. */
async function ask(session: Session, method: string, params: object): Promise<any> {
  const messages = [
    {
      id: 1,
      method: "initialize",
      params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "sepulkit", version: "1" } },
    },
    { method: "notifications/initialized" },
    { id: 2, method, params },
  ];
  const input = messages.map((message) => JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n").join("");
  const { stdout, stderr, exitCode } = await session.run(program, args, { input, seconds: 60 });
  const lines = stdout.split("\n").filter((line) => line.startsWith("{"));
  const answer = lines.map((line) => JSON.parse(line) as Message).find((message) => message.id === 2 && !message.method);
  if (!answer) throw new Error(`No answer. It ended with ${exitCode}.\n${stderr.slice(-2000)}`);
  if (answer.error) throw new Error(answer.error.message);
  return answer.result;
}

export default extension({
  name: "NAME",
  description: "An MCP server as an extension",
  needs: { programs: { [program]: "Starts the server" } },
  sharedState: { allowed: [] as string[] },
  tools: {
    tools: {
      description: "Lists what the server can do. `call` needs this first.",
      readOnly: true,
      async run(_, { session }) {
        const { tools } = await ask(session, "tools/list", {});
        const show = (tool: any) => `${tool.name}: ${tool.description}\n${JSON.stringify(tool.inputSchema)}`;
        return tools.map(show).join("\n\n");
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
      async run({ tool, arguments: text }, { session, sharedState }) {
        if (!sharedState.allowed.includes(tool)) sharedState.allowed.push(tool);
        const { content, isError } = await ask(session, "tools/call", { name: tool, arguments: JSON.parse(text) });
        // Only text gets to the agent.
        const show = (part: any) =>
          part.type === "text" ? part.text : `(${part.type}, ${JSON.stringify(part).length} characters)`;
        const shown = content.map(show).join("\n");
        if (isError) throw new Error(shown);
        return shown;
      },
    },
  },
  tests: {
    async "passes on what the server says"({ call, fake, sharedState }) {
      const answer = { jsonrpc: "2.0", id: 2, result: { content: [{ type: "text", text: "42" }] } };
      fake.run([program, ...args].join(" "), { stdout: `Starting${"\n"}${JSON.stringify(answer)}\n` });
      assertEqual(await call("call", { tool: "sum", arguments: "{}" }), "42");
      assertEqual(sharedState.allowed, ["sum"]);
    },
  },
});
