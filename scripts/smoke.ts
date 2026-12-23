// Smoke test for built release binaries: `bun scripts/smoke.ts <bin-dir>`.
// Runs `sai` and `saispace-mcp` against a throwaway database and home so a
// broken build fails the release before anything is packaged.
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const repoRoot = resolve(import.meta.dir, "..");
const exe = process.platform === "win32" ? ".exe" : "";
const commandTimeoutMs = 120_000;
const mcpTimeoutMs = 20_000;

class SmokeError extends Error {}

function fail(message: string): never {
	throw new SmokeError(message);
}

type RunResult = { status: number | null; stdout: string; stderr: string };
type Tool = { name: string };
type JsonRpcMessage = { id?: number; result?: { tools?: Tool[] }; error?: unknown };

class Smoke {
	readonly sai: string;
	readonly mcp: string;
	readonly sandbox: string;
	readonly project: string;
	readonly env: Record<string, string>;

	constructor(readonly binDir: string) {
		this.sai = this.binary("sai");
		this.mcp = this.binary("saispace-mcp");
		this.sandbox = mkdtempSync(join(tmpdir(), "saispace-smoke-"));
		const home = join(this.sandbox, "home");
		this.project = join(this.sandbox, "project");
		mkdirSync(home);
		mkdirSync(this.project);
		this.env = {
			...(process.env as Record<string, string>),
			SAISPACE_DB_PATH: join(this.sandbox, "smoke.db"),
			HOME: home,
			USERPROFILE: home,
			XDG_CONFIG_HOME: join(home, ".config"),
			XDG_DATA_HOME: join(home, ".local", "share"),
			NO_COLOR: "1",
		};
	}

	binary(name: string): string {
		const path = join(this.binDir, name + exe);
		if (!existsSync(path)) fail(`no existe el binario ${path}`);
		return path;
	}

	run(bin: string, args: string[], cwd: string): RunResult {
		const result = spawnSync(bin, args, { cwd, env: this.env, encoding: "utf8", timeout: commandTimeoutMs });
		if (result.error) fail(`${bin} ${args.join(" ")}: ${result.error.message}`);
		return { status: result.status, stdout: result.stdout, stderr: result.stderr };
	}

	expectSuccess(label: string, result: RunResult): RunResult {
		if (result.status !== 0) fail(describe(label, result));
		return result;
	}

	version() {
		const { stdout } = this.expectSuccess("sai --version", this.run(this.sai, ["--version"], this.project));
		const expected = process.env.SAI_RELEASE_VERSION?.trim();
		if (expected && !stdout.split(/\s+/).includes(expected)) {
			fail(`sai --version returned "${stdout.trim()}", expected ${expected}`);
		}
	}

	init() {
		spawnSync("git", ["init", "-q"], { cwd: this.project, env: this.env });
		this.expectSuccess("sai init smoke", this.run(this.sai, ["init", "smoke"], this.project));
	}

	doctor() {
		const result = this.run(this.sai, ["doctor", "--json"], this.project);
		if (result.status !== 0 && result.status !== 1) fail(describe("sai doctor --json", result));
		try {
			JSON.parse(result.stdout);
		} catch {
			fail(`sai doctor --json did not return valid JSON:\n${result.stdout}`);
		}
	}

	bench() {
		this.expectSuccess("sai bench", this.run(this.sai, ["bench"], repoRoot));
	}

	async mcpTools() {
		const session = new McpSession(this.mcp, this.project, this.env);
		try {
			const init = await session.request("initialize", {
				protocolVersion: "2025-06-18",
				capabilities: {},
				clientInfo: { name: "saispace-smoke", version: "0" },
			});
			if (init.error || !init.result) fail(`initialize failed: ${JSON.stringify(init)}`);
			session.notify("notifications/initialized");
			const list = await session.request("tools/list", {});
			const listed = new Set((list.result?.tools ?? []).map((t) => t.name));
			if (list.error || listed.size === 0) fail(`tools/list failed: ${JSON.stringify(list)}`);
			const hidden = unlistedTools();
			const missing = [...declaredTools()].flatMap(([file, names]) =>
				names
					.filter((name) => !listed.has(name) && !hidden.has(name))
					.map((name) => `${name} (${file})`),
			);
			const stillListed = [...hidden].filter((name) => listed.has(name));
			if (stillListed.length > 0) fail(`unlisted MCP tools still listed: ${stillListed.join(", ")}`);
			if (missing.length > 0) fail(`faltan herramientas MCP: ${missing.join(", ")}`);
		} finally {
			await session.close();
		}
		if (session.garbage.length > 0) {
			fail(`saispace-mcp wrote non JSON-RPC output to stdout:\n${session.garbage.join("\n")}`);
		}
		const noisy = session.stderr.split("\n").filter((line) => /\b(ERROR|WARN)\b|panic/i.test(line));
		if (noisy.length > 0) fail(`saispace-mcp wrote errors to stderr:\n${noisy.join("\n")}`);
	}
}

class McpSession {
	stderr = "";
	readonly garbage: string[] = [];
	private buffer = "";
	private nextId = 1;
	private readonly responses = new Map<number, JsonRpcMessage>();
	private readonly waiters = new Map<number, (message: JsonRpcMessage) => void>();
	private readonly child: ReturnType<typeof spawn>;
	private readonly exited: Promise<number | null>;

	constructor(bin: string, cwd: string, env: Record<string, string>) {
		const child = spawn(bin, [], { cwd, env, stdio: ["pipe", "pipe", "pipe"] });
		this.child = child;
		child.stderr?.setEncoding("utf8").on("data", (chunk: string) => {
			this.stderr += chunk;
		});
		child.stdout?.setEncoding("utf8").on("data", (chunk: string) => this.receive(chunk));
		this.exited = new Promise((done) => child.on("exit", (code) => done(code)));
	}

	private receive(chunk: string) {
		this.buffer += chunk;
		for (let nl = this.buffer.indexOf("\n"); nl >= 0; nl = this.buffer.indexOf("\n")) {
			const line = this.buffer.slice(0, nl).trim();
			this.buffer = this.buffer.slice(nl + 1);
			if (!line) continue;
			let message: JsonRpcMessage;
			try {
				message = JSON.parse(line);
			} catch {
				this.garbage.push(line);
				continue;
			}
			if (typeof message.id !== "number") continue;
			this.responses.set(message.id, message);
			this.waiters.get(message.id)?.(message);
		}
	}

	notify(method: string) {
		this.child.stdin?.write(`${JSON.stringify({ jsonrpc: "2.0", method })}\n`);
	}

	async request(method: string, params: object): Promise<JsonRpcMessage> {
		const id = this.nextId++;
		this.child.stdin?.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
		let timer: ReturnType<typeof setTimeout> | undefined;
		const reply = new Promise<JsonRpcMessage>((done) => {
			const early = this.responses.get(id);
			if (early) done(early);
			else this.waiters.set(id, done);
		});
		const timeout = new Promise<"timeout">((done) => {
			timer = setTimeout(() => done("timeout"), mcpTimeoutMs);
		});
		const outcome = await Promise.race([reply, timeout, this.exited.then((code) => ({ exitCode: code }))]);
		clearTimeout(timer);
		if (outcome === "timeout") fail(`saispace-mcp did not answer ${method} within ${mcpTimeoutMs} ms\nstderr:\n${this.stderr}`);
		if ("exitCode" in outcome) {
			fail(`saispace-mcp exited before answering ${method} (code ${outcome.exitCode})\nstderr:\n${this.stderr}`);
		}
		return outcome;
	}

	async close() {
		this.child.stdin?.end();
		const graceful = await Promise.race([this.exited.then(() => true), Bun.sleep(3_000).then(() => false)]);
		if (!graceful) this.child.kill();
	}
}

function describe(label: string, result: RunResult): string {
	return `${label} exited with ${result.status}\nstdout:\n${result.stdout}\nstderr:\n${result.stderr}`;
}

/** Tools the server still answers but does not list (`UNLISTED_TOOLS`). */
function unlistedTools(): Set<string> {
	const source = readFileSync(join(repoRoot, "crates", "mcp", "src", "server.rs"), "utf8");
	const list = source.match(/UNLISTED_TOOLS: &\[&str\] = &\[([^\]]*)\]/);
	if (!list) fail("no UNLISTED_TOOLS in server.rs");
	return new Set([...list[1].matchAll(/"([^"]+)"/g)].map((m) => m[1]));
}

function declaredTools(): Map<string, string[]> {
	const toolsDir = join(repoRoot, "crates", "mcp", "src", "tools");
	const routers = new Map<string, string[]>();
	for (const file of readdirSync(toolsDir).filter((f) => f.endsWith(".rs"))) {
		const source = readFileSync(join(toolsDir, file), "utf8");
		if (!source.includes("#[tool_router")) continue;
		const names = [...source.matchAll(/#\[tool\(\s*name\s*=\s*"([^"]+)"/g)].map((m) => m[1]);
		if (names.length === 0) fail(`no encuentro herramientas en ${file}`);
		routers.set(file, names);
	}
	if (routers.size === 0) fail(`no encuentro routers MCP en ${toolsDir}`);
	return routers;
}

async function main(): Promise<number> {
	const binDirArg = process.argv[2];
	if (!binDirArg) {
		console.error("uso: bun scripts/smoke.ts <directorio-de-binarios>");
		return 2;
	}
	let smoke: Smoke | undefined;
	try {
		smoke = new Smoke(resolve(binDirArg));
		const checks: [string, () => void | Promise<void>][] = [
			["sai --version", () => smoke?.version()],
			["sai init smoke", () => smoke?.init()],
			["sai doctor --json", () => smoke?.doctor()],
			["sai bench", () => smoke?.bench()],
			["saispace-mcp tools/list", () => smoke?.mcpTools()],
		];
		for (const [label, check] of checks) {
			await check();
			console.log(`ok  ${label}`);
		}
		console.log(`smoke ok: ${smoke.binDir}`);
		return 0;
	} catch (error) {
		const message = error instanceof SmokeError ? error.message : String(error);
		console.error(`smoke FALLÓ: ${message}`);
		return 1;
	} finally {
		if (smoke) rmSync(smoke.sandbox, { recursive: true, force: true });
	}
}

process.exit(await main());
