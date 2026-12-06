const status = document.querySelector("#status");
try {
  status.textContent = await window.__TAURI__.core.invoke("run_probe");
} catch (error) {
  status.textContent = `FAIL (${error})`;
}
document.title = status.textContent;
