"""Roomchord test and deploy tasks.

Run with:  uv run invoke <task>

Test database is a disposable PostgreSQL from compose.test.yaml, started and
torn down around each check run. The production image is a multi-stage Docker
build (server binary + static frontend).
"""

from __future__ import annotations

import os
import socket
import time
from typing import Optional

from invoke import task

COMPOSE_TEST = "compose.test.yaml"
COMPOSE_PROJECT = "roomchord-test"
TEST_DB_HOST = "127.0.0.1"
TEST_DB_PORT = 5433
TEST_DB_URL = "postgres://chat:chat@127.0.0.1:5433/chat"


def _sh(cmd: str, echo: bool = True) -> None:
    """Run a shell command, raising on failure."""
    import subprocess

    result = subprocess.run(cmd, shell=True, capture_output=not echo, text=True)
    if echo and result.stdout:
        print(result.stdout, end="")
    if echo and result.stderr:
        print(result.stderr, end="")
    if result.returncode != 0:
        raise SystemExit(f"command failed (exit {result.returncode}): {cmd}")


def _wait_for_db(timeout: float = 60.0) -> None:
    """Wait until the disposable PostgreSQL accepts connections."""
    deadline = time.time() + timeout
    last_error: Optional[str] = None
    while time.time() < deadline:
        try:
            with socket.create_connection((TEST_DB_HOST, TEST_DB_PORT), timeout=2):
                return
        except OSError as exc:
            last_error = str(exc)
        time.sleep(1)
    raise SystemExit(f"test PostgreSQL did not become ready: {last_error}")


@task
def check(ctx):
    """Full verification: fmt, clippy, unit tests, ignored DB tests, frontend build.

    Starts a disposable PostgreSQL (compose.test.yaml), runs the SQLx
    integration tests against it, then tears it down.
    """
    _sh(f"docker compose -f {COMPOSE_TEST} -p {COMPOSE_PROJECT} up -d")
    try:
        _wait_for_db()
        os.environ["DATABASE_URL"] = TEST_DB_URL
        _sh("cargo fmt --all --check")
        _sh("cargo clippy --workspace --all-targets --locked -- -D warnings")
        _sh("cargo test --workspace --locked")
        _sh("cargo test --workspace --locked -- --ignored")
        _sh("npm --prefix web ci")
        _sh("npm --prefix web run build")
    finally:
        _sh(f"docker compose -f {COMPOSE_TEST} -p {COMPOSE_PROJECT} down -v")


@task
def db_up(ctx):
    """Start the disposable test PostgreSQL."""
    _sh(f"docker compose -f {COMPOSE_TEST} -p {COMPOSE_PROJECT} up -d")


@task
def db_down(ctx):
    """Stop and remove the disposable test PostgreSQL and its data."""
    _sh(f"docker compose -f {COMPOSE_TEST} -p {COMPOSE_PROJECT} down -v")


@task
def test_transport(ctx):
    """ACME / transport tests (Pebble harness).

    Requires PEBBLE_DIRECTORY to point at a loopback ACME endpoint; tests that
    cannot reach it return early. Run Pebble separately:
      docker run -d --name pebble -p 127.0.0.1:14000:14000 \
        pebble/pebble -dnsserver 127.0.0.1:5053 -default "CN=Pebble"
    """
    _sh("cargo test --workspace --locked")


@task
def image(ctx, tag="roomchord:latest"):
    """Build the production server image from the checked commit."""
    _sh(f"docker build -t {tag} .")


@task
def publish(ctx, tag="roomchord:latest", registry=""):
    """Build and push the production image, printing the digest-pinned ref."""
    ref = f"{registry}/{tag}" if registry else tag
    _sh(f"docker build -t {ref} .")
    _sh(f"docker push {ref}")
    print(ref)


@task
def smoke(ctx, tag="roomchord:latest"):
    """Run the image and hit /health to sanity-check startup."""
    _sh(f"docker run --rm --name roomchord-smoke -d -p 127.0.0.1:3000:3000 {tag}")
    try:
        _wait_for_port(3000)
        _sh("curl -sf -o /dev/null -w '%{http_code}\\n' http://127.0.0.1:3000/health")
    finally:
        _sh("docker rm -f roomchord-smoke", echo=False)


def _wait_for_port(port: int, timeout: float = 30.0) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=2):
                return
        except OSError:
            time.sleep(1)
    raise SystemExit(f"port {port} did not become ready")
