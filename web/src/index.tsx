import { render } from "@solidjs/web";
import { createSignal } from "solid-js";

function App() {
  const [status, setStatus] = createSignal("Checking server…");

  void fetch("/health").then(
    (response) => setStatus(response.status === 204 ? "Server ready" : "Server unavailable"),
    () => setStatus("Server unavailable"),
  );

  return <p role="status">{status()}</p>;
}

const root = document.getElementById("app");
if (root) render(App, root);
