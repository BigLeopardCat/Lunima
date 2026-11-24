"""Start an isolated, password-protected test cluster and run the kernel storage and scheduling checks."""
import argparse
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, required=True, help="PostgreSQL directory containing initdb and pg_ctl")
    runs = parser.add_mutually_exclusive_group()
    runs.add_argument("--python-sdk", action="store_true", help="also exercise the wheel installed in this Python environment")
    runs.add_argument("--measure-runtime", nargs=argparse.REMAINDER, metavar="ARG",
                      help="run only the mixed workload in the isolated cluster, passing the remaining arguments to measure-runtime.py")
    runs.add_argument("--measure-model-pressure", nargs=argparse.REMAINDER, metavar="ARG",
                      help="run the model pressure workload in the isolated cluster, passing the remaining arguments to measure-model-pressure.py")
    runs.add_argument("--evaluate-evidence", nargs=argparse.REMAINDER, metavar="ARG",
                      help="run the cited retrieval and memory replay on SQLite and this new PostgreSQL cluster")
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    binaries = args.bin.resolve(strict=True)
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)

    def pg(executable, *arguments):
        subprocess.run([str(binaries / executable), *map(str, arguments)], check=True, creationflags=flags)

    pg("postgres", "--version")
    with tempfile.TemporaryDirectory(prefix="lunima-pg-test-") as directory:
        base = Path(directory)
        data, password_file = base / "data", base / "password"
        password = secrets.token_hex(24)
        password_file.write_text(password, encoding="ascii")
        pg("initdb", "-D", data, "-U", "lunima_test", "-A", "scram-sha-256", "--locale=C", "-E", "UTF8", "--pwfile", password_file)
        password_file.unlink()
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        pg("pg_ctl", "-D", data, "-l", base / "postgres.log", "-o", f"-h 127.0.0.1 -p {port}", "-w", "start")
        try:
            env = {**os.environ, "LUNIMA_TEST_DATABASE_URL": f"postgres://lunima_test:{password}@127.0.0.1:{port}/postgres?sslmode=disable"}
            if args.evaluate_evidence is not None:
                env["LUNIMA_RETRIEVAL_TEST_URL"] = env["LUNIMA_TEST_DATABASE_URL"]
                if "--lexical-only" not in args.evaluate_evidence:
                    import psycopg
                    with psycopg.connect(env["LUNIMA_RETRIEVAL_TEST_URL"]) as db:
                        db.execute("CREATE EXTENSION vector")
                subprocess.run([sys.executable, "-I", "sdk/python/evals/evidence.py", *args.evaluate_evidence],
                               check=True, env=env, cwd=root)
                return
            for script, arguments in (("measure-runtime.py", args.measure_runtime),
                                      ("measure-model-pressure.py", args.measure_model_pressure)):
                if arguments is not None:
                    subprocess.run([sys.executable, "-I", f"scripts/{script}", *arguments, "--backend", "postgres"],
                                   check=True, env=env, cwd=root)
                    return
            subprocess.run(["cargo", "test", "--locked", "-p", "lunima-core", "--no-default-features", "--features", "postgres-store",
                            "--test", "parallel", "--test", "follow_ups", "--test", "agents", "--test", "agent_runtime",
                            "--", "--ignored"], check=True, env=env, cwd=root)
            env["DATABASE_URL"] = env["LUNIMA_TEST_DATABASE_URL"]
            subprocess.run(["cargo", "run", "--locked", "-p", "lunima-core", "--example", "embedded", "--no-default-features",
                            "--features", "postgres-store"], check=True, env=env, cwd=root)
            if args.python_sdk:
                subprocess.run([sys.executable, "-I", "-m", "unittest", "discover", "-s", "sdk/python/tests", "-v"],
                               check=True, env=env, cwd=root)
                subprocess.run([sys.executable, "-I", "scripts/test-host-checkpoint.py", "-v"],
                               check=True, env=env, cwd=root)
        finally:
            pg("pg_ctl", "-D", data, "-m", "fast", "-w", "stop")


if __name__ == "__main__":
    main()
