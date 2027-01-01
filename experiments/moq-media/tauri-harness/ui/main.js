const invoke = window.__TAURI__.core.invoke;
const el = id => document.getElementById(id);
const display = value => el("status").textContent = JSON.stringify(value, null, 2);
el("start").onclick = () => invoke("start", {config:Object.fromEntries(["url","trust","run","peer"].map(id=>[id,el(id).value]))}).catch(display);
el("stop").onclick = () => invoke("stop").catch(display);
el("source").onchange = () => invoke("select", {source:Number(el("source").value)}).catch(display);
async function poll() {
  try {
    const [running, error, calls, voice] = await invoke("status");
    const result = {running, error, calls};
    if (voice) {
      const [transport, protocol, source, gate, receivedBytes] = voice;
      Object.assign(result, {transport, protocol, source, gate, receivedBytes});
    }
    display(result);
  } catch (error) { display(error); }
  setTimeout(poll, 500);
}
poll();

// Opt-in direct-binary smoke invokes the same commands as the buttons.
window.runSmoke = async () => {
  try {
    await invoke("start", {config:Object.fromEntries(["url","trust","run","peer"].map(id=>[id,el(id).value]))});
    setTimeout(() => invoke("select", {source:1}).catch(display), 3000);
    setTimeout(() => invoke("stop").catch(display), 8000);
  } catch (error) { display(error); }
};
