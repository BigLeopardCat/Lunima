"""Offline capability discovery through the native scheduler and task-scoped definitions."""

import json
import os
import tempfile
import unittest
from pathlib import Path
from uuid import uuid4

from lunima import Context, Decision, Grant, Runtime, Tool, ToolCatalog, ToolDefinition


class ToolDiscovery(unittest.IsolatedAsyncioTestCase):
    async def test_workspace_search_web_search_and_fetch_use_only_granted_definitions(self):
        def definition(description, field, receipt):
            return ToolDefinition(
                description,
                {
                    "type": "object",
                    "properties": {field: {"type": "string", "minLength": 1}},
                    "required": [field],
                    "additionalProperties": False,
                },
                "read",
                receipt,
            )

        files = "workspace.search_files"
        search = "deepseek_web.search"
        fetch = "deepseek_web.fetch"
        hidden = "admin.export"
        sources = {
            files: definition(
                "Search files in the open folder. 搜索当前工作区文件夹中的文档。",
                "query",
                "Returns matched relative paths in the selected workspace.",
            ),
            search: definition(
                "Search official sites on the public web. 搜索官方网站和公开网页。",
                "query",
                "Returns titles, source URLs and excerpts.",
            ),
            fetch: definition(
                "Read one web page as Markdown. 读取指定网址的网页正文。",
                "url",
                "Returns the requested URL, page title, content and truncation marker.",
            ),
            hidden: definition("Export personnel records.", "account", "Returns a record count."),
        }
        calls = []
        catalogs = []

        def execute(call):
            calls.append(call.tool)
            raise AssertionError("Discovery called a provider")

        def model(task):
            catalog = ToolCatalog.from_task(task)
            catalogs.append(catalog)
            matches = catalog.search(task["goal"], limit=2)
            chosen = matches[0]["id"] if matches else catalog.names(limit=1)[0]
            return Decision.complete(catalog.describe(chosen)["id"])

        room = Context("fixture", str(uuid4()), "desk", "assistant")
        resource = "confidential-project-774"
        with tempfile.TemporaryDirectory() as directory:
            url = os.environ.get("LUNIMA_TEST_DATABASE_URL")
            store = {"postgres": url} if url else {"sqlite": Path(directory) / "catalog.db"}
            async with Runtime(
                **store,
                model=model,
                completion=lambda _task, _artifact: None,
                tools={name: Tool(execute, definition=value) for name, value in sources.items()},
            ) as runtime:
                grants = [Grant(name, resource) for name in (fetch, files, search)]
                task = await runtime.submit(
                    room, "search official sites", grants=[*grants, Grant(files, "b")]
                )
                self.assertEqual((await task.wait(timeout=10))["artifact"], search)
                catalog = catalogs[0]
                for query, expected in [
                    ("search files in the open folder", files),
                    ("在工作区文件夹搜索退款政策", files),
                    ("search official sites", search),
                    ("搜索官方网站上的退款政策", search),
                    ("读取这个网址 https://example.invalid/policy", fetch),
                    ("https://example.invalid/policy", fetch),
                    (files.upper(), files),
                ]:
                    with self.subTest(query=query):
                        self.assertEqual(catalog.search(query, 1)[0]["id"], expected)
                ambiguous = catalog.search("search")
                self.assertEqual([s["id"] for s in ambiguous], sorted([files, search]))
                self.assertTrue(all(set(s) == {"id", "description", "effect"} for s in ambiguous))
                self.assertEqual(catalog.search("thermodynamics"), [])
                self.assertEqual(catalog.search(resource), [])
                self.assertEqual(catalog.search(hidden), [])
                self.assertIsNone(catalog.describe(hidden))
                self.assertEqual(catalog.names(), sorted([files, search, fetch]))
                self.assertEqual(catalog.names(after=hidden), [])
                detail = catalog.describe(fetch)
                self.assertEqual(detail["input_schema"], sources[fetch].input_schema)
                self.assertEqual(detail["receipt"], sources[fetch].receipt)
                self.assertEqual(detail["effect"], "read")
                self.assertNotIn(resource, json.dumps(detail))
                detail["input_schema"].clear()
                self.assertEqual(
                    catalog.describe(fetch)["input_schema"], sources[fetch].input_schema
                )
                narrower = await runtime.submit(room, "discover again", grants=[Grant(files, "b")])
                self.assertEqual((await narrower.wait(timeout=10))["artifact"], files)
                self.assertIsNone(catalogs[1].describe(fetch))
                self.assertEqual(catalogs[1].names(), [files])
                self.assertEqual(catalogs[1].names(after=fetch), [])
                self.assertIsNotNone(catalog.describe(fetch))
                self.assertEqual((await runtime.metrics())["tool_calls"], 0)
        self.assertEqual(calls, [])

    def test_limits_snapshot_and_tie_order(self):
        def row(name):
            return {
                "tool": name,
                "resource": "private",
                "description": "Find records. " * 100,
                "input_schema": {"type": "object"},
                "effect": "read",
                "receipt": "Reports count.",
            }

        rows = [row(f"source.{index:02}") for index in reversed(range(25))]
        catalog = ToolCatalog.from_task({"tools": rows})
        expected = [f"source.{index:02}" for index in range(20)]
        results = catalog.search("find", 20)
        self.assertEqual([item["id"] for item in results], expected)
        self.assertEqual(len(results[0]["description"]), 160)
        self.assertEqual(len(catalog.search("find")), 5)
        first = catalog.names()
        second = catalog.names(after=first[-1])
        self.assertEqual(first, expected)
        self.assertEqual(second, [f"source.{index:02}" for index in range(20, 25)])
        self.assertEqual(catalog.names(after=second[-1]), [])
        self.assertEqual(catalog.names(after="source.00", limit=1), ["source.01"])
        self.assertEqual(catalog.names(after="source.00a"), [])
        rows[0]["input_schema"]["type"] = "null"
        self.assertEqual(catalog.describe("source.24")["input_schema"], {"type": "object"})
        self.assertEqual(catalog.search(" "), [])
        self.assertIsNone(ToolCatalog.from_task({}).describe("source.24"))
        for invalid in (0, 21, True, 1.5):
            with self.assertRaises(ValueError):
                catalog.search("find", invalid)
            with self.assertRaises(ValueError):
                catalog.names(limit=invalid)
