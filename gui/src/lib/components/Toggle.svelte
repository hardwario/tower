<script lang="ts">
  // A switch with its words; a click on them switches it too.
  let {
    checked,
    disabled = false,
    label,
    hint,
    bare = false,
    onchange,
  }: {
    checked: boolean;
    disabled?: boolean;
    label: string;
    /** More about it, or why it is disabled. */
    hint?: string;
    /** Its words stand elsewhere already: only the switch. */
    bare?: boolean;
    onchange: (v: boolean) => void;
  } = $props();
</script>

<label class={{ disabled }} title={hint}>
  <button
    type="button"
    role="switch"
    class="toggle"
    aria-checked={checked}
    aria-label={label}
    {disabled}
    onclick={() => onchange(!checked)}
  >
    <span class="knob"></span>
  </button>
  {#if !bare}<span aria-hidden="true">{label}</span>{/if}
</label>

<style>
  label {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    font-size: 13px;
    white-space: nowrap;
    cursor: pointer;
  }
  label.disabled {
    color: var(--text-muted);
    cursor: default;
  }
  .toggle {
    position: relative;
    width: 36px;
    height: 20px;
    padding: 0;
    border-radius: 10px;
    border: none;
    background: var(--border-strong);
    cursor: pointer;
    flex: none;
    transition: background 0.15s;
  }
  .toggle[aria-checked="true"] {
    background: var(--accent);
  }
  .toggle:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .knob {
    position: absolute;
    top: 2px;
    left: 2px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.25);
    transition: transform 0.15s;
  }
  .toggle[aria-checked="true"] .knob {
    transform: translateX(16px);
  }
</style>
