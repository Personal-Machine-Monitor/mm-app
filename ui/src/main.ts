import { mount } from "svelte";
import App from "./App.svelte";
import "./theme.css";

// the theme picked in Settings, if any (else the OS decides)
try {
  const theme = localStorage.getItem("mm-theme");
  if (theme) document.documentElement.dataset.theme = theme;
} catch {
  // storage blocked: follow the OS
}

mount(App, { target: document.getElementById("app")! });
