import { describe, expect, it } from "vitest";
import { SeqFeed } from "./seq-feed.svelte";

type Item = { seq: number };
const items = (from: number, to: number): Item[] => Array.from({ length: to - from + 1 }, (_, i) => ({ seq: from + i }));
const seqs = (feed: SeqFeed<Item>) => feed.items.map((i) => i.seq);

describe("a feed mirrored in the window", () => {
  it("loads once and follows the batches, whichever come twice", async () => {
    const feed = new SeqFeed(async () => items(1, 3), (all) => all);
    const loading = feed.load();
    feed.receive(items(3, 4));
    await loading;
    expect(seqs(feed)).toEqual([1, 2, 3, 4]);
    feed.receive(items(4, 5));
    expect(seqs(feed)).toEqual([1, 2, 3, 4, 5]);
  });

  it("loads again when it missed some", async () => {
    let ring = items(1, 2);
    const feed = new SeqFeed(async () => ring, (all) => all);
    await feed.load();
    ring = items(1, 9);
    feed.receive(items(9, 9));
    await new Promise((r) => setTimeout(r));
    expect(seqs(feed)).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9]);
  });

  it("keeps to its bound, and its numbers over a clear", async () => {
    const feed = new SeqFeed(async () => items(1, 9), (all) => all.slice(-4));
    await feed.load();
    expect(seqs(feed)).toEqual([6, 7, 8, 9]);
    feed.clear();
    feed.receive(items(9, 10));
    expect(seqs(feed)).toEqual([10]);
  });

  it("says why it did not load, and follows all the same", async () => {
    const feed = new SeqFeed<Item>(
      () => Promise.reject({ code: "stopped", message: "the service stopped" }),
      (all) => all,
    );
    await feed.load();
    expect(feed.error).toMatchObject({ code: "stopped" });
    feed.receive(items(7, 8));
    expect(seqs(feed)).toEqual([7, 8]);
  });
});
