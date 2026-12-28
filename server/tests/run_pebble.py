"""Run workspace tests against a local Pebble server with real validation.

Usage: python3 server/tests/run_pebble.py /path/to/pebble/source --binary /path/to/pebble
The source checkout supplies Pebble's test API certificate and CA.
"""

import argparse
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import tempfile
import time
import urllib.request


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("--binary", default="pebble")
    args = parser.parse_args()
    source = args.source.resolve()
    api_ca = source / "test/certs/pebble.minica.pem"
    context = ssl.create_default_context(cafile=str(api_ca))

    # Reserve distinct ports while constructing the configuration.
    with (
        socket.socket() as api,
        socket.socket() as management,
        socket.socket(socket.AF_INET6) as validator,
    ):
        api.bind(("127.0.0.1", 0))
        management.bind(("127.0.0.1", 0))
        validator.bind(("::", 0))
        api_port = api.getsockname()[1]
        management_port = management.getsockname()[1]
        tls_port = validator.getsockname()[1]

    config = json.loads((source / "test/config/pebble-config.json").read_text())
    settings = config["pebble"]
    settings.update(
        listenAddress=f"127.0.0.1:{api_port}",
        managementListenAddress=f"127.0.0.1:{management_port}",
        certificate=str(source / settings["certificate"]),
        privateKey=str(source / settings["privateKey"]),
        tlsPort=tls_port,
        retryAfter={"authz": 1, "order": 1},
    )
    env = os.environ.copy()
    env.pop("PEBBLE_VA_ALWAYS_VALID", None)
    env.update(PEBBLE_VA_NOSLEEP="1", PEBBLE_AUTHZREUSE="0")

    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        config_path = directory / "pebble.json"
        config_path.write_text(json.dumps(config))
        issuer = directory / "issuer.pem"
        log = directory / "pebble.log"
        with log.open("w") as output:
            process = subprocess.Popen(
                [args.binary, "-config", str(config_path)],
                env=env,
                stdout=output,
                stderr=subprocess.STDOUT,
            )
            try:
                deadline = time.monotonic() + 10
                while True:
                    if process.poll() is not None:
                        raise RuntimeError("Pebble exited before becoming ready")
                    try:
                        with urllib.request.urlopen(
                            f"https://localhost:{management_port}/roots/0",
                            context=context,
                            timeout=1,
                        ) as response:
                            issuer.write_bytes(response.read())
                        break
                    except OSError:
                        if time.monotonic() >= deadline:
                            raise
                        time.sleep(0.1)

                env.update(
                    PEBBLE_DIRECTORY=f"https://localhost:{api_port}/dir",
                    PEBBLE_API_CA=str(api_ca),
                    PEBBLE_ISSUER_CA=str(issuer),
                    PEBBLE_TLS_PORT=str(tls_port),
                )
                result = subprocess.run(
                    ["cargo", "test", "--workspace"],
                    cwd=Path(__file__).resolve().parents[2],
                    env=env,
                    check=False,
                )
                return result.returncode
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                print(log.read_text())


if __name__ == "__main__":
    raise SystemExit(main())
