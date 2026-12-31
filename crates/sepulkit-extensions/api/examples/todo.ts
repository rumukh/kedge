import { assert, button, checkbox, column, extension, input, list, row, spacer, text } from "sepulkit";

interface Todo {
  id: number;
  title: string;
  done: boolean;
}

const open = (todos: Todo[]) => todos.filter((todo) => !todo.done);

export default extension({
  name: "todo",
  description: "A todo list for the project that you share with its agents.",
  // The list is still there in the next session. What the user is writing belongs to this one.
  projectState: { todos: [] as Todo[], nextId: 1 },
  sessionState: { draft: "" },

  tools: {
    add: {
      description:
        "Adds a todo to the list of the project that the user sees. Use it for what has to be done later.",
      parameters: {
        title: { type: "string", description: "What has to be done, in a few words" },
        first: { type: "boolean", description: "Before all others", optional: true },
      },
      run({ title, first }, { projectState }) {
        const todo = { id: projectState.nextId++, title, done: false };
        if (first) projectState.todos.unshift(todo);
        else projectState.todos.push(todo);
        return `Added as number ${todo.id}.`;
      },
    },
    done: {
      description: "Ticks off a todo.",
      parameters: { id: { type: "integer" } },
      run({ id }, { projectState }) {
        const todo = projectState.todos.find((todo) => todo.id === id);
        if (!todo) throw new Error(`There's no todo with the number ${id}.`);
        todo.done = true;
        const [next] = open(projectState.todos);
        return next ? `The next one is ${next.id}: ${next.title}` : "That was the last one.";
      },
    },
  },

  panels: {
    todos: {
      title: "Todo",
      view({ projectState, sessionState }) {
        const { todos } = projectState;
        const left = open(todos);
        const add = () => {
          const title = sessionState.draft.trim();
          if (title === "") return;
          todos.push({ id: projectState.nextId++, title, done: false });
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
                  projectState.todos = left;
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
    async "the user can tick off what the agent has added"({ call, panel, projectState }) {
      await call("add", { title: "Buy milk" });
      const todos = panel("todos");
      assert(todos.text.includes("1 open"));
      await todos.change("todos/1/done", true);
      assert(projectState.todos[0]?.done);
      assert(todos.text.includes("0 open"));
    },
    async "the user can add one, too"({ panel }) {
      const todos = panel("todos");
      await todos.change("draft", "Call mum");
      await todos.submit("draft");
      assert(todos.text.includes("Call mum"));
    },
  },
});
