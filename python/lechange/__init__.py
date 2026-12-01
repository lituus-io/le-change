# Copyright (c) 2024-2026 Lituus-io. All rights reserved.
"""
LeChange - Ultra-fast Git change detection powered by Rust.

Copyright (c) 2024-2026 Lituus-io. All rights reserved.
Author: terekete <spicyzhug@gmail.com>
License: AGPL-3.0-or-later (commercial license available)
"""

from lechange._lechange import (
    ChangeDetector,
    Config,
    ChangedFiles,
    PatternMatcher,
    PathUtil,
    FileRecovery,
    OutputWriter,
    escape_json,
    safe_output_escape,
    format_json_array,
    format_matrix,
    load_yaml_patterns,
    LeChangeError,
    GitError,
    ConfigError,
    PathError,
    RuntimeError as LeChangeRuntimeError,
    RecoveryError,
    YamlError,
    ShallowCloneError,
)

# Single source of truth: the installed distribution's version (pyproject.toml)
try:
    from importlib.metadata import PackageNotFoundError, version as _dist_version

    try:
        __version__ = _dist_version("lechange")
    except PackageNotFoundError:  # running from a source checkout
        __version__ = "0.3.3"
except ImportError:  # pragma: no cover
    __version__ = "0.3.3"
__author__ = "terekete"
__email__ = "spicyzhug@gmail.com"
__license__ = "AGPL-3.0-or-later"

__all__ = [
    "ChangeDetector",
    "Config",
    "ChangedFiles",
    "PatternMatcher",
    "PathUtil",
    "FileRecovery",
    "OutputWriter",
    "escape_json",
    "safe_output_escape",
    "format_json_array",
    "format_matrix",
    "load_yaml_patterns",
    "LeChangeError",
    "GitError",
    "ConfigError",
    "PathError",
    "LeChangeRuntimeError",
    "RecoveryError",
    "YamlError",
    "ShallowCloneError",
    "__version__",
]
