// A numbered feed of the back end mirrored in the window (the broker's messages, the console's lines):
// loaded once from the service, then followed by batches; a gap in the numbers (the window missed some)
// loads it again.

export class SeqFeed<T extends { seq: number }> {
  /** Oldest first. */
  items = $state.raw<T[]>([]);
  /** Why the last load failed. */
  error = $state.raw<unknown>(null);
  private last = 0;
  /** What came while it loads. */
  private early: T[] | null = null;
  /** Asked to load while it did: what it gets may be older than the question. */
  private again = false;
  private fetch: () => Promise<T[]>;
  private trim: (items: T[]) => T[];

  /** `trim` keeps the window's part of it bounded. */
  constructor(fetch: () => Promise<T[]>, trim: (items: T[]) => T[]) {
    this.fetch = fetch;
    this.trim = trim;
  }

  receive(batch: T[]): void {
    if (this.early) {
      this.early.push(...batch);
      return;
    }
    const fresh = batch.filter((item) => item.seq > this.last);
    if (!fresh.length) return;
    if (this.last && fresh[0].seq > this.last + 1) {
      void this.load();
      return;
    }
    this.last = fresh[fresh.length - 1].seq;
    this.items = this.trim([...this.items, ...fresh]);
  }

  async load(): Promise<void> {
    if (this.early) {
      this.again = true;
      return;
    }
    this.early = [];
    try {
      const all = await this.fetch();
      this.items = this.trim(all);
      this.last = all.at(-1)?.seq ?? this.last;
      this.error = null;
    } catch (e) {
      this.error = e;
      // What is missing stays missing: without this every later batch would load again.
      this.last = 0;
    } finally {
      const early = this.early;
      this.early = null;
      this.receive(early);
    }
    if (this.again) {
      this.again = false;
      await this.load();
    }
  }

  /** Forget the items; the numbers go on. */
  clear(): void {
    this.items = [];
  }
}
