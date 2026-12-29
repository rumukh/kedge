// Expect NoReply. See the other one.
import { panel, text } from "sepulkit";

export const reversed = new Array(4_294_967_295).reverse();

export default panel({
  title: "Hostile",
  state: {},
  view: () => text("never seen"),
});