// Проверка посредника без сети: node --test server/helper-ai/test.mjs
import assert from 'node:assert/strict';
import test from 'node:test';

import worker, { ask, messagesOf, replyOf } from './worker.js';

const ok = (content) => new Response(JSON.stringify({ choices: [{ message: { content } }] }), { status: 200 });
const status = (code, headers = {}) => new Response('{}', { status: code, headers });
const body = (extra = {}) => ({ v: 1, q: 'открой ютуб', ...extra });
const REPLY = '{"say":"Открываю YouTube.","do":[{"a":"open","url":"https://www.youtube.com","new":true}],"need":null}';

test('запрос браузера превращается в сообщения модели', () => {
  const m = messagesOf(body({
    turns: [{ q: 'привет', a: 'Привет!' }],
    ctx: { settings: [{ ref: 's1', title: 'Режим' }] },
    more: [{ ask: '{"say":"","do":[],"need":"tabs"}', got: { tabs: [{ id: 1, title: 'YouTube' }] } }],
  }));
  assert.equal(m[0].role, 'system');
  assert.deepEqual(m.slice(1).map((x) => x.role), ['user', 'assistant', 'user', 'assistant', 'user']);
  assert.deepEqual(JSON.parse(m[3].content), { q: 'открой ютуб', context: { settings: [{ ref: 's1', title: 'Режим' }] } });
  assert.deepEqual(JSON.parse(m[5].content), { data: { tabs: [{ id: 1, title: 'YouTube' }] } });
});

test('чужие и слишком большие запросы не проходят', () => {
  assert.throws(() => messagesOf({ q: 'x' }));
  assert.throws(() => messagesOf(body({ q: '' })));
  assert.throws(() => messagesOf(body({ q: 'x'.repeat(301) })));
  assert.throws(() => messagesOf(body({ turns: Array(5).fill({ q: 'a', a: 'b' }) })));
  assert.throws(() => messagesOf(body({ ctx: [] })));
  assert.throws(() => messagesOf(body({ more: [{ ask: 'x', got: {} }, { ask: 'x', got: {} }, { ask: 'x', got: {} }] })));
  assert.throws(() => messagesOf(body({ turns: [{ q: 'a' }] })));
});

test('ответ модели разбирается и чистится', () => {
  assert.deepEqual(replyOf(REPLY), { say: 'Открываю YouTube.', do: [{ a: 'open', url: 'https://www.youtube.com', new: true }], need: null });
  assert.equal(replyOf('```json\n' + REPLY + '\n```').say, 'Открываю YouTube.');
  assert.equal(replyOf('Вот ответ: ' + REPLY).do.length, 1);
  // Незнакомые действия выбрасываются, при «need» действия не выполняются.
  assert.deepEqual(replyOf('{"say":"x","do":[{"a":"rm -rf"},{"a":"key","k":"reload"}]}').do, [{ a: 'key', k: 'reload' }]);
  assert.deepEqual(replyOf('{"say":"","do":[{"a":"tab","op":"close"}],"need":"tabs"}'), { say: '', do: [], need: 'tabs' });
  assert.deepEqual(replyOf('{"say":"","do":[],"need":{"settings":"шрифт"}}').need, { settings: 'шрифт' });
  assert.equal(replyOf('не JSON'), null);
  assert.equal(replyOf('{"say":"","do":[]}'), null);
  assert.equal(replyOf('{"say":"' + 'а'.repeat(900) + '","do":[]}').say.length, 600);
});

test('лимит у одной модели — спрашивается следующая, и она отдыхает', async () => {
  const asked = [];
  const fetchImpl = async (_url, init) => {
    const { model } = JSON.parse(init.body);
    asked.push(model);
    return model === 'a' ? status(429, { 'retry-after': '120' }) : ok(REPLY);
  };
  const env = { GROQ_API_KEY: 'k', GROQ_MODELS: 'a,b' };
  const out = await ask(env, messagesOf(body()), fetchImpl);
  assert.equal(out.model, 'b');
  assert.deepEqual(asked, ['a', 'b']);
  // «a» отдыхает: второй вопрос сразу к «b».
  asked.length = 0;
  await ask(env, messagesOf(body()), fetchImpl);
  assert.deepEqual(asked, ['b']);
});

test('модель не поняла JSON-режим — тот же вопрос без него', async () => {
  const bodies = [];
  const fetchImpl = async (_url, init) => {
    const b = JSON.parse(init.body);
    bodies.push(b);
    return b.response_format ? status(400) : ok(REPLY);
  };
  const out = await ask({ GROQ_API_KEY: 'k', GROQ_MODELS: 'openai/gpt-oss-x' }, messagesOf(body()), fetchImpl);
  assert.equal(out.say, 'Открываю YouTube.');
  assert.equal(bodies[0].reasoning_effort, 'low');
  assert.equal(bodies[1].reasoning_effort, undefined);
});

test('без ключа Groq и при плохом ключе отвечает Cloudflare', async () => {
  const runs = [];
  const AI = { run: async (model, input) => { runs.push([model, !!input.response_format]); return { response: JSON.parse(REPLY) }; } };
  const out = await ask({ AI, CF_MODELS: 'cf-a' }, messagesOf(body()), () => assert.fail('Groq без ключа'));
  assert.equal(out.model, 'cf-a');
  assert.deepEqual(runs, [['cf-a', true]]);
  let groq = 0;
  const out2 = await ask({ AI, CF_MODELS: 'cf-b', GROQ_API_KEY: 'bad', GROQ_MODELS: 'x,y' }, messagesOf(body()), async () => { groq++; return status(401); });
  assert.equal(out2.model, 'cf-b');
  assert.equal(groq, 1);
});

test('кончилась дневная квота Cloudflare — ответ «лимит»', async () => {
  const AI = { run: async () => { throw new Error('4006: you have used up your daily free allocation of 10,000 neurons'); } };
  assert.deepEqual(await ask({ AI, CF_MODELS: 'cf-quota' }, messagesOf(body())), { error: 'limit' });
});

test('HTTP: путь, метод, размер, ошибки', async () => {
  const env = { AI: { run: async () => ({ response: REPLY }) }, CF_MODELS: 'cf-http' };
  const post = (b, path = '/v1/agent') => worker.fetch(new Request(`https://x.workers.dev${path}`, { method: 'POST', body: typeof b === 'string' ? b : JSON.stringify(b) }), env);
  assert.equal((await worker.fetch(new Request('https://x.workers.dev/'), env)).status, 200);
  assert.equal((await post(body(), '/nope')).status, 404);
  assert.equal((await worker.fetch(new Request('https://x.workers.dev/v1/agent'), env)).status, 405);
  assert.equal((await post('x'.repeat(30000))).status, 413);
  assert.equal((await post('{')).status, 400);
  const r = await post(body());
  assert.equal(r.status, 200);
  assert.deepEqual(await r.json(), { say: 'Открываю YouTube.', do: [{ a: 'open', url: 'https://www.youtube.com', new: true }], need: null, model: 'cf-http' });
  const slow = { ...env, LIMIT: { limit: async () => ({ success: false }) } };
  assert.equal((await worker.fetch(new Request('https://x.workers.dev/v1/agent', { method: 'POST', body: JSON.stringify(body()) }), slow)).status, 429);
  assert.equal((await worker.fetch(new Request('https://x.workers.dev/v1/agent', { method: 'POST', body: JSON.stringify(body()) }), {})).status, 502);
});
