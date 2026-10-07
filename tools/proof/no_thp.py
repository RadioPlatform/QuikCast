#!/usr/bin/env python3
"""External Linux experiment launcher; opt only this process out of THP, then exec."""
import ctypes
import os
import sys

# Linux v6.12 include/uapi/linux/prctl.h; no shared sysfs settings are changed.
PR_SET_THP_DISABLE = 41
PR_GET_THP_DISABLE = 42
libc = ctypes.CDLL("libc.so.6", use_errno=True)
libc.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
libc.prctl.restype = ctypes.c_int
if libc.prctl(PR_SET_THP_DISABLE, 1, 0, 0, 0) != 0:
    raise OSError(ctypes.get_errno(), "per-process THP opt-out failed")
if libc.prctl(PR_GET_THP_DISABLE, 0, 0, 0, 0) != 1:
    raise RuntimeError("per-process THP opt-out not accepted")
if sys.argv[1:] != ["--config", "/quikcast.toml"]:
    raise ValueError("proof launcher requires the fixed lab configuration")
os.execv("/usr/local/bin/quikcast", ["quikcast", "--config", "/quikcast.toml"])
