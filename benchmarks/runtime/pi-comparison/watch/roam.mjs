import assert from "node:assert/strict";
import { setImmediate as frame } from "node:timers/promises";
export async function roamSetup({ load, context }) {
	const { sessionsServer } = await load(
		"apps/roam/plugins/sessions/test/sessions.ts",
	);
	const { serveAgentConversation } = await load(
		"apps/roam/plugins/sessions/agent-conversation.ts",
	);
	const { defineFacet } = await load("apps/roam/src/api/v1/index.ts");
	const s = await sessionsServer(context);
	const session = await s.session("Robot");
	const people = await Promise.all(
		Array.from({ length: 4 }, (_, i) => s.n.person("P" + i)),
	);
	return {
		session,
		server: s.n.host,
		people,
		facet: {
			name: "pi.sessions",
			facet: defineFacet((host) => serveAgentConversation(host)),
		},
		close: () => s.close(),
	};
}
export async function roamObservers({ load, context, world, tier, setup, durable, windowSize, limit }) {
	// AgentConversation omits Durable's optional window. Supply it only in matched runs.
	if (limit === 32) {
		const observe = durable.observeConversation.bind(durable);
		durable.observeConversation = (id, observer, ctx) =>
			observe(id, observer, ctx, { min: windowSize() });
	}
	const { withTicks, MyMarks, Workspace } = await load(
		"apps/roam/src/api/v1/index.ts",
	);
	const { ROOT_CONVERSATION: conversation } = await load(
		"apps/roam/src/api/v1/testing.ts",
	);
	const { AgentConversation, SessionPresence, ReadAt, ROOT_MAIN } = await load(
		"apps/roam/plugins/sessions/contract.ts",
	);
	const { ConversationModels } = await load(
		"apps/roam/plugins/transcript/conversation-model.ts",
	);
	const { createHost, memoryLinkPair } = await load(
		"packages/chord/src/index.ts",
	);
	const pages = [];
	const traffic = { chord_up_bytes: 0, chord_down_bytes: 0, chord_up_frames: 0, chord_down_frames: 0 };
	function meter(link, direction) {
		const send = link.send.bind(link);
		link.send = (message) => {
			if (!link.closed) {
				traffic[`chord_${direction}_frames`]++;
				traffic[`chord_${direction}_bytes`] += message.byteLength;
			}
			send(message);
		};
	}
	const errors = [];
	async function connect(i, target, principal) {
		const client = createHost({
			readyTimeout: 2000,
			onError: (e) => errors.push(e),
		});
		function reconnect() {
			const [up, down] = memoryLinkPair();
			meter(up, "up");
			meter(down, "down");
			target.accept(down, { principal: setup.people[i] }, context);
			client.connect(up, { principal }, context);
			return up;
		}
		const up = reconnect();
		await client.load([], context);
		return { client, up, reconnect };
	}
	let pending = 0;
	const clients = [],
		active = new Map();
	let notifications = 0,
		rows = 0,
		older = 0,
		live = 0;
	async function wait(r, predicate) {
		const deadline = Date.now() + 8000;
		while (!predicate()) {
			if (r.error) throw r.error;
			if (Date.now() > deadline)
				throw Error(
					"Roam observer timeout " + JSON.stringify(r.entries?.().slice(-5)),
				);
			await frame();
		}
		if (r.error) throw r.error;
	}
	const offline = new Map();
	const prior = new Map();
	async function attach(i) {
		if (prior.has(i)) {
			assert.equal(notifications, prior.get(i).notifications);
			assert.equal(live, prior.get(i).live);
		}
		const saved = offline.get(i);
		if (saved) {
			offline.delete(i);
			active.set(i, saved);
			for (const link of saved.links) link.up = link.reconnect();
			return;
		}
		const r = { stop: Promise.withResolvers() };
		active.set(i, r);
		let host = world.host;
		if (tier === "page") {
			const session = setup.session;
			// The harness test server has no Session route. Dial each provider
			// directly over Chord, keeping both replicas through link loss.
			const [worker, server] = await Promise.all([
				connect(i, world.host, { kind: "worker", session }),
				connect(i, setup.server, { kind: "server" }),
			]);
			pages.push(worker, server);
			host = worker.client;
			r.links = [worker, server];
			r.side = server.client
				.root(async (ctx) => {
					const [, marks, workspace] = await Promise.all([
						ctx.get(SessionPresence, { session }),
						ctx.get(MyMarks, {}),
						ctx.get(Workspace, { workspace: session }),
					]);
					const activity = await workspace.activity.watch(ctx);
					const check = (value) =>
						assert.equal(value.summary?.main ?? ROOT_MAIN, conversation);
					check(activity.value);
					activity.start(async (call) => {
						if (call.kind === "failed") r.error = call.error;
						else check(call.value);
					});
					// Treat the settled answer as shown (no DOM visibility simulation).
					r.mark = (value) =>
						marks.set(
							{ workspace: session, row: session, mark: ReadAt.name, value },
							ctx,
						);
					await r.stop.promise;
					await activity.stop();
				}, context)
				.catch((e) => {
					r.error = e;
				});
		}
		if (r.side) await wait(r, () => r.mark);
		r.task = host
			.root(
				async (ctx) => {
					const feed = withTicks(
						await ctx.get(
							AgentConversation,
							{ session: setup.session, conversation },
							{ readyTimeout: 2000 },
						),
						"read",
					);
					assert(feed);
					r.feed = feed;
					r.ctx = ctx;
					const changed = () => {
						notifications++;
						if (i === 0) rows = r.entries().length;
					};
					if (tier === "server") {
						const watch = await feed.view.watch(ctx);
						r.view = watch.value;
						r.entries = () => r.view.entries;
						changed();
						watch.start(async (call) => {
							if (call.kind === "failed") r.error = call.error;
							else {
								r.view = call.value;
								changed();
							}
						});
						r.ready = true;
						await r.stop.promise;
						await watch.stop();
					} else {
						assert(["client", "page"].includes(tier));
						const models = (clients[i] ??= new ConversationModels((flush) => {
							pending++;
							const id = setImmediate(() => {
								pending--;
								flush();
							});
							return () => {
								pending--;
								clearImmediate(id);
							};
						}));
						const model = (r.model = models.of(limit === 100 ? feed : {
							view: feed.view,
							entries: (query, ctx) => feed.entries({ ...query, limit: Math.min(query.limit, limit) }, ctx),
						}));
						r.entries = () =>
							model
								.items()
								.filter((x) => x.kind === "entry")
								.map((x) => x.entry);
						r.run = async (action) => {
							try {
								return { kind: "done", value: await action(ctx) };
							} catch (error) {
								r.error = error;
								return { kind: "failed", error };
							}
						};
						const unsub = model.subscribe(changed);
						const subs = ["busy", "failure", "answer", "slots", "queued"].map(
							(key) => model.live.subscribe(key, () => live++),
						);
						const unfollow = model.follow(r.run);
						await frame();
						await wait(r, () => model.state() === "ready");
						if (i === 0) rows = r.entries().length;
						r.ready = true;
						await r.stop.promise;
						unfollow();
						unsub();
						subs.forEach((f) => f());
					}
				},
				context,
				{ principal: setup.people[i] },
			)
			.catch((e) => {
				r.error = e;
			});
		await wait(r, () => r.ready);
	}
	async function detach(i, closing = false) {
		const r = active.get(i);
		if (!closing) {
			prior.set(i, {
				entries: structuredClone(r.entries()),
				notifications,
				live,
			});
			if (r.links) {
				r.links.forEach((link) => link.up.close());
				offline.set(i, r);
				active.delete(i);
				await frame();
				return;
			}
		}
		r.stop.resolve();
		await r.side;
		await r.task;
		active.delete(i);
		if (r.error) throw r.error;
	}
	async function history(i) {
		const r = active.get(i),
			before = r.entries().length;
		if (r.model) {
			assert.equal(r.model.earlier(), "more");
			r.model.loadEarlier(r.run);
			await wait(r, () => r.model.earlier() !== "loading");
			r.earlier = r.entries().slice(0, r.entries().length - before);
		} else {
			const page = await r.feed.entries(
				{ maxEntry: (r.earlier ?? r.entries())[0].id - 1, order: "descending", limit },
				r.ctx,
			);
			r.earlier = page.items;
		}
		assert(r.earlier.length > 0);
		older += r.earlier.length;
	}
	async function settled(i, turn, mode) {
		const r = active.get(i);
		await frame();
		await wait(r, () => {
			const entries = r.entries();
			const start = entries.findLastIndex((e) =>
				e.model?.some(
					(m) =>
						m.role === "user" &&
						m.content.some((c) => c.text === "question " + turn),
				),
			);
			if (start < 0) return false;
			const messages = entries.slice(start + 1).flatMap((e) => e.model ?? []);
			const last = messages.at(-1);
			if (
				last?.role !== "assistant" ||
				last.stopReason !== "stop" ||
				last.content[0]?.text !== "done"
			)
				return false;
			if (mode !== "text") {
				const result = messages.find(
					(m) => m.role === "toolResult" && m.toolCallId === "call-probe",
				);
				assert.equal(result?.isError, false);
				assert.equal(result.toolName, mode);
				if (mode === "read")
					assert.equal(result.content[0].text, "fixture-read.");
				else assert.deepEqual(result.content, []);
			}
			r.answer = last.timestamp;
			if (r.model)
				return (
					pending === 0 &&
					!r.model.live.get("busy") &&
					!r.model.live.get("failure")
				);
			const live = r.view.docs["pi.live"];
			return !live?.run && !live?.runFailure;
		});
		await r.mark?.(r.answer);
		const entries = r.entries();
		assert.equal(new Set(entries.map((e) => e.id)).size, entries.length);
		if (prior.has(i)) {
			const old = prior.get(i).entries;
			assert(entries.length === old.length + 2 || entries.length === windowSize());
			assert.deepEqual(entries.slice(0, -2), old.slice(2 - entries.length));
		}
	}
	return {
		attach,
		detach,
		history,
		settled,
		stats: () => ({ notifications, rows, older, live, ...traffic }),
		entries: () => active.get(0)?.entries() ?? [],
		earlier: () => active.get(0)?.earlier ?? [],
		async close() {
			for (const [i, r] of offline) active.set(i, r);
			await Promise.all([...active.keys()].map((i) => detach(i, true)));
			await Promise.all(pages.splice(0).map(({ client }) => client.close(context)));
			await frame();
			clients.length = 0;
			offline.clear();
			prior.clear();
			rows = 0;
			assert.deepEqual(errors, []);
		},
	};
}
