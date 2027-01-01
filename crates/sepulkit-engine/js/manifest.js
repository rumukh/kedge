// What an extension adds, as data. The host keeps it, so that it doesn't have to run the extension
// to know its tools and panels.

const entries = (record) => Object.entries(record ?? {});

function parameterOf(name, { type, description, optional, ...more }) {
  return {
    name,
    type,
    description,
    optional: Boolean(optional),
    enum: more.enum,
    minimum: more.minimum,
    maximum: more.maximum,
    items: more.items && parameterOf("", more.items),
    properties: more.properties && parametersOf(more.properties),
  };
}

const parametersOf = (parameters) =>
  entries(parameters).map(([name, parameter]) => parameterOf(name, parameter));

const HOOKS = ["beforePrompt", "beforeCall", "afterCall", "beforeEnd"];

function needsOf({ network, secrets, programs, folders, conversation, costs } = {}) {
  const reasons = (record) => entries(record).map(([name, why]) => ({ name, why }));
  return {
    network: reasons(network),
    secrets: entries(secrets).map(([name, { server, program, why }]) => ({ name, server, program, why })),
    programs: reasons(programs),
    folders: entries(folders).map(([path, { access, why }]) => ({ path, access, why })),
    conversation,
    costs,
  };
}

export function manifestOf(definition) {
  return {
    name: definition.name,
    description: definition.description,
    needs: needsOf(definition.needs),
    tools: entries(definition.tools).map(([name, tool]) => ({
      name,
      description: tool.description,
      parameters: parametersOf(tool.parameters),
      readOnly: Boolean(tool.readOnly),
      confirms: typeof tool.confirm === "function",
    })),
    commands: entries(definition.commands).map(([name, { title, key, confirm }]) => ({
      name,
      title,
      key,
      confirm,
    })),
    panels: entries(definition.panels).map(([name, { title, key, refresh, onKey }]) => ({
      name,
      title,
      key,
      refresh: refresh?.seconds,
      keys: typeof onKey === "function",
    })),
    hooks: HOOKS.filter((name) => typeof definition.hooks?.[name] === "function"),
    renderers: Object.keys(definition.renderers ?? {}),
    themes: entries(definition.themes).map(([name, { title, dark, colors, syntax }]) => ({
      name,
      title,
      dark,
      colors,
      syntax: syntax ?? {},
    })),
    tests: Object.keys(definition.tests ?? {}).length,
    mcp: Boolean(definition.mcp),
  };
}
