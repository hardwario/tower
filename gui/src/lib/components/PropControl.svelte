<script lang="ts">
  // The widget for a property that can be set. It shows the value that the node has, or the one it has been
  // asked to take, until it says no.
  import { pending } from "../pending.svelte";
  import type { Node, Prop } from "../types";
  import ValueInput from "./ValueInput.svelte";

  let { node, prop, disabled = false }: { node: Node; prop: Prop; disabled?: boolean } = $props();

  const value = $derived.by(() => {
    const asked = pending.of(node, prop.name);
    return asked && !asked.error ? asked.value : (node.states[prop.name]?.value ?? prop.default ?? null);
  });
</script>

<!-- A control is moved until it feels right; a setting is a number that somebody has in mind. -->
<ValueInput
  {prop}
  {value}
  disabled={disabled || prop.access === "local_setting"}
  slides={prop.access === "control"}
  onchange={(v) => void pending.set(node, prop.name, v)}
/>
