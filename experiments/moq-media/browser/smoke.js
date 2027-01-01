import { Clock, Connection } from "@moq/net";

window.smoke = async (hash) => {
  const result = document.querySelector("#result");
  try {
    const session = await Connection.connect({
      url: new URL("https://127.0.0.1:4443/spike"),
      webtransport: { serverCertificateHashes: [{ value: hash }] },
      websocket: { enabled: false },
      timeout: Clock.Duration.secs(8),
    });
    try {
      result.textContent = `PASS browser transport=${session.transport} protocol=${session.version}`;
      return result.textContent;
    } finally {
      await session.close();
    }
  } catch (error) {
    result.textContent = `FAIL browser ${error.name}: ${error.message}`;
    console.error(error);
    return result.textContent;
  }
};
