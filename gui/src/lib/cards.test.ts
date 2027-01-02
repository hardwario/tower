import { expect, it } from "vitest";
import { arranged, changed, inOrder } from "./cards";

const nodes = [1, 2, 3, 4].map((addr_num) => ({ addr_num }));
const order = (of: { addr_num: number }[]) => of.map((n) => n.addr_num);

it("puts the cards in their order, and a new node after them", () => {
  expect(order(arranged(nodes, []))).toEqual([1, 2, 3, 4]);
  const cards = inOrder([{ addr_num: 3 }, { addr_num: 1 }], []);
  expect(order(arranged(nodes, cards))).toEqual([3, 1, 2, 4]);
});

it("keeps what was said of a card when the order changes, of a node that is away too", () => {
  const cards = [{ addr: 9, hidden: true }, { addr: 2, shows: "humidity" }];
  expect(inOrder(nodes.slice(0, 2), cards)).toEqual([
    { addr: 1, placed: true },
    { addr: 2, shows: "humidity", placed: true },
    { addr: 9, hidden: true },
  ]);
});

it("changes one card and leaves the order alone", () => {
  const cards = changed(changed([], { addr: 3, shows: "humidity" }), { addr: 3, hidden: true });
  expect(cards).toEqual([{ addr: 3, shows: "humidity", hidden: true }]);
  expect(order(arranged(nodes, cards))).toEqual([1, 2, 3, 4]);
});
