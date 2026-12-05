#!/usr/bin/env python3
"""MA 自循环只读可观测性与 GitHub 对账工具。"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

from pathlib import Path
from typing import Any


# 审计结果格式版本与账本版本相互独立。
SCHEMA_VERSION = 1
STATE_SCHEMA_V1 = 1
STATE_SCHEMA_V2 = 2
EVENT_SCHEMA_VERSION = 1

API_VERSION = "2022-11-28"
DEFAULT_REPO = "oahcom/ai-memory-adapter"
PER_PAGE = 100
MAX_RETRIES = 3
RETRY_DELAYS = (0.25, 0.5)
TTL_SECONDS = 1800
RENEW_INTERVAL_SECONDS = 600
HEARTBEAT_STALE_SECONDS = RENEW_INTERVAL_SECONDS * 2
MAX_FIX_ROUNDS = 3
REPEATED_FINGERPRINT_LIMIT = 2

EXIT_OK = 0
EXIT_DRIFT = 1
EXIT_UNKNOWN = 2
EXIT_CONFIG = 3

VALID_SHA = re.compile(r"^[0-9a-f]{40,64}$")
VALID_ITEM_ID = re.compile(r"^AID-[0-9]{4}-[0-9]{3}$")
VALID_REPO = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")

STATUS_OK = "OK"
STATUS_DRIFT = "DRIFT"
STATUS_UNKNOWN = "UNKNOWN"

ACTIVE_STATES = {
    "PLANNED",
    "READY",
    "ACTIVE",
    "REBASE_REQUIRED",
    "BLOCKED",
}
TERMINAL_STATES = {"MERGED"}


class AuditConfigError(Exception):
    """本地审计配置或账本结构错误。"""


class TransportError(Exception):
    """远端请求不能提供可信证据。"""


class HttpError(TransportError):
    def __init__(self, status: int):
        super().__init__(f"HTTP {status}")
        self.status = status


class UrllibTransport:
    """唯一的 urllib 网络边界，可由内存 Fixture 替换。"""

    def __init__(
        self,
        token: str | None = None,
        timeout: float = 10.0,
        sleep=time.sleep,
    ):
        self.token = token
        self.timeout = timeout
        self.sleep = sleep

    def get(self, url: str) -> dict[str, Any]:
        headers = {
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": API_VERSION,
            "User-Agent": "MA-loop-status/1",
        }
        if self.token:
            headers["Authorization"] = f"Bearer {self.token}"

        request = urllib.request.Request(
            url,
            headers=headers,
            method="GET",
        )

        for attempt in range(MAX_RETRIES):
            try:
                with urllib.request.urlopen(
                    request,
                    timeout=self.timeout,
                ) as response:
                    raw = response.read()
                    try:
                        body = json.loads(raw.decode("utf-8"))
                    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
                        raise TransportError("响应不是有效 JSON") from exc

                    if not isinstance(body, dict):
                        raise TransportError("响应 JSON 顶层不是对象")

                    return {
                        "status": response.status,
                        "headers": dict(response.headers.items()),
                        "body": body,
                    }

            except urllib.error.HTTPError as exc:
                if exc.code in (403, 429) and attempt < MAX_RETRIES - 1:
                    self.sleep(RETRY_DELAYS[attempt])
                    continue
                raise HttpError(exc.code) from exc
            except (
                urllib.error.URLError,
                TimeoutError,
                OSError,
            ) as exc:
                raise TransportError(
                    f"网络请求失败: {type(exc).__name__}"
                ) from exc

        raise TransportError("HTTP 重试耗尽")



__all__ = [n for n in globals() if not n.startswith('__')]
