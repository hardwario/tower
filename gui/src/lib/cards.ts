// How the Dashboard is arranged: what the user changed of it.

import type { Card, Node } from "./types";

type Addressed = Pick<Node, "addr_num">;

/** The nodes whose cards were put somewhere, in that order; the others after them, as they come. */
export function arranged<N extends Addressed>(nodes: N[], cards: Card[]): N[] {
  const placed = new Map(cards.filter((c) => c.placed).map((c, i) => [c.addr, i]));
  const of = (n: N) => placed.get(n.addr_num) ?? placed.size;
  return [...nodes].sort((a, b) => of(a) - of(b));
}

/** The cards with something else about one of them. */
export function changed(cards: Card[], change: Card): Card[] {
  const known = cards.some((c) => c.addr === change.addr);
  return known ? cards.map((c) => (c.addr === change.addr ? { ...c, ...change } : c)) : [...cards, change];
}

/** The cards with those of `nodes` put in this order; those of nodes that are not here now stay. */
export function inOrder(nodes: Addressed[], cards: Card[]): Card[] {
  const here = nodes.map(({ addr_num: addr }) => ({ ...cards.find((c) => c.addr === addr), addr, placed: true }));
  return [...here, ...cards.filter((c) => !here.some((h) => h.addr === c.addr))];
}
