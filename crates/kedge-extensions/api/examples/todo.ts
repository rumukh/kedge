import { assert, button, checkbox, column, extension, input, list, row, spacer, text } from "kedge";

interface Todo {
  id: number;
  title: string;
  done: boolean;
}

const open = (todos: Todo[]) => todos.filter((todo) => !todo.done);

export default extension({
  name: "todo",
  description: "A todo list that you share with the agent.",
  sessionState: { todos: [] as Todo[], nextId: 1, draft: "" },

  tools: {
    add: {
      description:
        "Adds a todo to the list that the user sees. Use it for work with several steps.",
      parameters: {
        title: { type: "string", description: "What has to be done, in a few words" },
        first: { type: "boolean", description: "Before all others", optional: true },
      },
      run({ title, first }, { sessionState }) {
        const todo = { id: sessionState.nextId++, title, done: false };
        if (first) sessionState.todos.unshift(todo);
        else sessionState.todos.push(todo);
        return `Added as number ${todo.id}.`;
      },
    },
    done: {
      description: "Ticks off a todo.",
      parameters: { id: { type: "integer" } },
      run({ id }, { sessionState }) {
        const todo = sessionState.todos.find((todo) => todo.id === id);
        if (!todo) throw new Error(`There's no todo with the number ${id}.`);
        todo.done = true;
        const [next] = open(sessionState.todos);
        return next ? `The next one is ${next.id}: ${next.title}` : "That was the last one.";
      },
    },
  },

  hooks: {
    beforeEnd({ notes }, { sessionState }) {
      const left = open(sessionState.todos);
      if (left.length > 0 && notes === 0) {
        return `The todo list still has: ${left.map((todo) => todo.title).join("; ")}.`;
      }
    },
  },

  panels: {
    todos: {
      title: "Todo",
      view({ sessionState }) {
        const { todos } = sessionState;
        const left = open(todos);
        const add = () => {
          const title = sessionState.draft.trim();
          if (title === "") return;
          todos.push({ id: sessionState.nextId++, title, done: false });
          sessionState.draft = "";
        };
        return column([
          row([
            text(`${left.length} open`, { tone: "muted" }),
            spacer(),
            left.length < todos.length &&
              button({
                id: "tidy",
                label: "Remove what's done",
                onClick: () => {
                  sessionState.todos = left;
                },
              }),
          ]),
          row([
            input({
              id: "draft",
              label: "New todo",
              placeholder: "What has to be done?",
              value: sessionState.draft,
              onChange: (value) => {
                sessionState.draft = value;
              },
              onSubmit: add,
            }),
            button({ id: "add", label: "Add", tone: "accent", onClick: add }),
          ]),
          list({
            id: "todos",
            items: todos,
            key: (todo) => todo.id,
            empty: "Nothing to do",
            row: (todo) =>
              checkbox({
                id: "done",
                label: todo.title,
                checked: todo.done,
                onChange: (checked) => {
                  todo.done = checked;
                },
              }),
          }),
        ]);
      },
    },
  },

  tests: {
    async "the user can tick off what the agent has added"({ call, panel, sessionState }) {
      await call("add", { title: "Buy milk" });
      const todos = panel("todos");
      assert(todos.text.includes("1 open"));
      await todos.change("todos/1/done", true);
      assert(sessionState.todos[0]?.done);
      assert(todos.text.includes("0 open"));
    },
    async "the user can add one, too"({ panel }) {
      const todos = panel("todos");
      await todos.change("draft", "Call mum");
      await todos.submit("draft");
      assert(todos.text.includes("Call mum"));
    },
    async "the agent is reminded once"({ call, hooks }) {
      await call("add", { title: "Buy milk" });
      assert((await hooks.beforeEnd({ notes: 0 }))?.includes("Buy milk"));
      assert((await hooks.beforeEnd({ notes: 1 })) === undefined);
    },
  },
});
