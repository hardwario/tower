<script lang="ts">
  // The skeleton of T38: the window, the IPC and the build work end to end. The shell, the
  // sidebar and the pages come with gui/TASKS.md GT2.
  import { getVersion } from "@tauri-apps/api/app";

  let version = $state("");
  getVersion().then((v) => (version = v));
</script>

<main>
  <h1>TOWER Playground</h1>
  {#if version}<p class="version">Version {version}</p>{/if}
</main>

<style>
  main {
    font-family: system-ui, sans-serif;
    display: grid;
    place-content: center;
    min-height: 100vh;
    margin: 0;
    text-align: center;
  }
  .version {
    opacity: 0.6;
  }
</style>
