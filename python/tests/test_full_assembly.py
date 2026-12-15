"""Check the Core entry point imports only its in-memory dependencies."""

import subprocess
import sys
from textwrap import dedent


def test_root_runs_in_memory_without_importing_optional_dependencies() -> None:
    subprocess.run(
        [
            sys.executable,
            "-c",
            dedent(
                """
                import asyncio
                import sys
                from importlib.abc import MetaPathFinder

                class BlockOptionalImports(MetaPathFinder):
                    def find_spec(self, fullname, path=None, target=None):
                        optional_modules = {'http.server', 'apcore.acl_loader', 'apcore.registry.watcher'}
                        optional_packages = {'yaml', 'watchdog', 'aiohttp', 'opentelemetry'}
                        if fullname in optional_modules or fullname.split('.')[0] in optional_packages:
                            raise AssertionError(f'Kernel imported optional dependency {fullname}')

                sys.meta_path.insert(0, BlockOptionalImports())
                from apcore import APCore, APCoreOptions, AllowAllAuthorizer, InMemoryAuditSink

                app = APCore.in_memory(APCoreOptions(authorizer=AllowAllAuthorizer(), audit_sink=InMemoryAuditSink()))

                @app.module(id='example.add')
                def add(left: int, right: int) -> int:
                    return left + right

                async def exercise():
                    assert (await app.executor.validate_async('example.add', {'left': 2, 'right': 3})).valid
                    assert await app.call_async('example.add', {'left': 2, 'right': 3}) == {'result': 5}

                asyncio.run(exercise())
                app.close()
                """
            ),
        ],
        check=True,
    )
