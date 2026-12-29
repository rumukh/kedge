import { assert, button, column, input, list, panel, row, text } from "sepulkit";

interface Todo {
  id: number;
  title: string;
  done: boolean;
}

export default panel({
  title: "Todo",
  state: { todos: [] as Todo[], draft: "", nextId: 1 },

  view({ state, set }) {
    const open = state.todos.filter((todo) => !todo.done).length;

    const add = () => {
      const title = state.draft.trim();
      if (title === "") return;
      const todo: Todo = { id: state.nextId, title, done: false };
      set({ todos: [...state.todos, todo], nextId: state.nextId + 1, draft: "" });
    };
    const toggle = (id: number) =>
      set({
        todos: state.todos.map((todo) => (todo.id === id ? { ...todo, done: !todo.done } : todo)),
      });

    return column(
      [
        text("Todo", { style: "heading" }),
        text(`${open} open`, { tone: "muted" }),
        row([
          input({
            id: "draft",
            label: "New todo",
            placeholder: "What needs doing?",
            value: state.draft,
            onChange: (draft) => set({ draft }),
            onSubmit: add,
          }),
          button({ id: "add", label: "Add", tone: "accent", onClick: add }),
        ]),
        list({
          id: "todos",
          items: state.todos,
          key: (todo) => String(todo.id),
          empty: "Nothing to do",
          row: (todo) =>
            row([
              button({
                id: "toggle",
                label: todo.done ? "Reopen" : "Done",
                onClick: () => toggle(todo.id),
              }),
              text(todo.title, { tone: todo.done ? "muted" : "normal" }),
            ]),
        }),
      ],
      { gap: "medium" },
    );
  },

  tests: {
    "adds what was typed": (panel) => {
      panel.type("draft", "Buy milk");
      panel.click("add");
      assert(panel.text.includes("Buy milk"));
      assert(panel.text.includes("1 open"));
    },
    "ignores an empty draft": (panel) => {
      panel.click("add");
      assert(panel.text.includes("Nothing to do"));
    },
    "marks an item as done": (panel) => {
      panel.type("draft", "Buy milk");
      panel.submit("draft");
      panel.click("todos/1/toggle");
      assert(panel.text.includes("0 open"));
    },
  },
});
