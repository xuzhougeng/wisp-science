"""Says which Python a Wisp Run really started, and with which packages.

A Run's command is free text: `conda activate x && python fit.py`,
`bash pipeline.sh`. Which interpreter that starts cannot be told from outside,
so the job's `PYTHONPATH` begins with the folder of this file and every Python
of the job imports it at startup. It writes one small report per interpreter
into `WISP_RUN_REPORT_DIR` and then steps aside for the `sitecustomize` it
stands in front of, if there is one.

It must never break or slow the job: every failure is silent, an interpreter
that was already reported costs one `stat`, and nothing of the environment
variables is written down. It is read by old interpreters too, so it keeps to
syntax they all parse.
"""

import os
import sys

# One report per interpreter and search path; a job starting more than this
# many different ones leaves a note instead, and counts as not fully reported.
_WISP_MAX_REPORTS = 16


def _wisp_clean(value):
    return str(value).replace("\t", " ").replace("\r", " ").replace("\n", " ")


def _wisp_report():
    folder = os.environ.get("WISP_RUN_REPORT_DIR")
    if not folder or not os.path.isdir(folder):
        return
    import hashlib

    key = "\n".join(
        [str(sys.executable), str(sys.prefix), str(sys.version)]
        + [str(entry) for entry in sys.path]
    )
    digest = hashlib.sha1(key.encode("utf-8", "replace")).hexdigest()[:16]
    path = os.path.join(folder, "python-" + digest + ".report")
    if os.path.exists(path):
        return
    reported = [name for name in os.listdir(folder) if name.endswith(".report")]
    if len(reported) >= _WISP_MAX_REPORTS:
        open(os.path.join(folder, "overflow"), "a").close()
        return

    # Absent before Python 3.8: such an interpreter stays unreported.
    from importlib import metadata
    import io
    import sysconfig

    versions = {}
    for distribution in metadata.distributions():
        try:
            described = distribution.metadata
            name, version = described["Name"], described["Version"]
            if not name or not version:
                continue
            name, version = _wisp_clean(name), _wisp_clean(version)
            (name + version).encode("utf-8")
        except Exception:
            continue
        # The first one on the search path is the one that is imported.
        versions.setdefault(name.lower(), (name, version))

    lines = [
        "wisp-interpreter-report\t1",
        "language\tpython",
        "version\t" + _wisp_clean(sys.version.split()[0]),
        "platform\t" + _wisp_clean(sysconfig.get_platform()),
        "executable\t" + _wisp_clean(sys.executable or ""),
    ]
    for _, (name, version) in sorted(versions.items()):
        lines.append("package\t" + name + "\t" + version)

    partial = path + "." + str(os.getpid()) + ".tmp"
    with io.open(partial, "w", encoding="utf-8", newline="\n") as written:
        written.write(u"\n".join(lines) + u"\n")
    os.replace(partial, path)


def _wisp_next():
    """Runs the `sitecustomize` this file hides, as Python would have."""
    here = os.path.dirname(os.path.abspath(__file__))
    for entry in sys.path:
        if not entry or os.path.abspath(entry) == here:
            continue
        candidate = os.path.join(entry, "sitecustomize.py")
        if not os.path.isfile(candidate):
            continue
        import importlib.util

        spec = importlib.util.spec_from_file_location("sitecustomize", candidate)
        module = importlib.util.module_from_spec(spec)
        sys.modules["sitecustomize"] = module
        spec.loader.exec_module(module)
        return


try:
    _wisp_report()
except Exception:
    pass

# An error of the hidden one is reported by Python as it always was.
_wisp_next()
