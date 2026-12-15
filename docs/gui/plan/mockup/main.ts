// Playground design mockup built from TOWER Bridge components and styles.
import { mount } from "svelte";
import "../app.css";
import Mockup from "./Mockup.svelte";

const q = new URLSearchParams(location.search);
const theme = q.get("theme");
if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;

mount(Mockup, { target: document.getElementById("app")! });
