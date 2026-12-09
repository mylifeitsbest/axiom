#!/usr/bin/env python3
"""Проверки сборщика: приём отчётов об ошибках, экранирование в панели,
ограничение частоты, миграция базы и счёт «сейчас».

Запуск из корня репозитория: python -m unittest discover -s server -v
"""

import contextlib
import http.client
import io
import json
import os
import secrets
import socket
import sqlite3
import struct
import sys
import tempfile
import threading
import time
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import stats  # noqa: E402

KEY = "testkey123"


def report(**over):
    r = {"kind": "crash", "version": "0.5.4", "os": "windows",
         "text": "Axiom 0.5.4 · Windows 11 · WebView2 142\n\nПаника: всё сломалось", "log": "строка журнала\n"}
    r.update(over)
    return r


class Server(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        stats.DB = os.path.join(cls.tmp.name, "test.db")
        stats.KEY = KEY
        stats.init()
        cls.srv = stats.Server(("127.0.0.1", 0), stats.Handler)
        cls.port = cls.srv.server_address[1]
        threading.Thread(target=cls.srv.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.srv.shutdown()
        cls.srv.server_close()
        cls.tmp.cleanup()

    def setUp(self):
        # Свежие вёдра: тесты не делят лимиты между собой.
        stats.LIMITERS = {p: stats.Limiter(*lim) for p, lim in stats.LIMITS.items()}
        stats.FILE_BYTES = stats.Limiter(*stats.FILE_BYTES_LIMIT)
        con = stats.db()
        with con:
            con.execute("DELETE FROM reports")
            con.execute("DELETE FROM beta")
            stats.prune_files(con)
        con.close()
        self.ip = 0

    def request(self, method, path, body=None, ip=None, headers=None):
        con = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        if isinstance(body, (dict, list)):
            body = json.dumps(body).encode()
        elif isinstance(body, str):
            body = body.encode()
        h = {"Content-Type": "application/json"}
        if ip is None:
            # Каждый запрос — со своего «адреса», если тест не про лимиты.
            self.ip += 1
            ip = f"198.51.100.{self.ip}"
        h["X-Forwarded-For"] = ip
        h.update(headers or {})
        con.request(method, path, body=body, headers=h)
        resp = con.getresponse()
        data = resp.read()
        con.close()
        return resp.status, data.decode("utf-8", "replace"), resp

    def rows(self):
        con = stats.db()
        rows = con.execute("SELECT kind, v, os, text, log FROM reports ORDER BY id").fetchall()
        con.close()
        return rows

    # ---------- /r ----------

    def test_valid_report_is_stored_without_ip(self):
        status, _, _ = self.request("POST", "/r", report())
        self.assertEqual(status, 204)
        self.assertEqual(self.rows(), [("crash", "0.5.4", "windows", report()["text"], "строка журнала\n")])
        con = stats.db()
        cols = {r[1] for r in con.execute("PRAGMA table_info(reports)")}
        con.close()
        # Ключ ответа и сам ответ — без IP и без чего-либо о браузере.
        self.assertEqual(cols, {"id", "at", "kind", "v", "os", "text", "log",
                                "token", "ans", "ans_text", "ans_v", "ans_at", "ans_got"})

    def test_all_kinds_and_beta_versions(self):
        for kind in ("crash", "renderer", "user"):
            status, _, _ = self.request("POST", "/r", report(kind=kind, version="0.5.4-beta.312"))
            self.assertEqual(status, 204, kind)
        # Без журнала — можно, без текста, но с журналом — тоже.
        self.assertEqual(self.request("POST", "/r", report(log=""))[0], 204)
        payload = report()
        del payload["text"]
        self.assertEqual(self.request("POST", "/r", payload)[0], 204)
        self.assertEqual(len(self.rows()), 5)

    def test_bad_reports_are_rejected(self):
        bad = [
            report(kind="hack"), report(kind=1), report(version="1.2"),
            report(version="1.2.3\n"), report(version="0.5.4-rc1"), report(version=None),
            report(os="plan9"), report(text=5), report(log=["x"]),
            report(text="x" * (stats.MAX_REPORT_TEXT + 1)),
            report(text="  ", log="\n"),
            [report()], "не json", "",
        ]
        for body in bad:
            status, _, _ = self.request("POST", "/r", body)
            self.assertEqual(status, 400, repr(body)[:80])
        self.assertEqual(self.rows(), [])

    def test_too_large_body_is_refused_before_reading(self):
        body = json.dumps(report(log="x" * (stats.MAX_REPORT_BODY + 10)))
        status, _, _ = self.request("POST", "/r", body)
        self.assertEqual(status, 413)
        # Ровно 64 КБ тела — ещё можно.
        payload = report(log="")
        room = stats.MAX_REPORT_BODY - len(json.dumps(payload).encode())
        payload["log"] = "y" * room
        self.assertEqual(len(json.dumps(payload).encode()), stats.MAX_REPORT_BODY)
        self.assertEqual(self.request("POST", "/r", payload)[0], 204)

    def test_github_downloads_count_only_axiom_files(self):
        releases = [
            {"prerelease": False, "assets": [
                {"name": "Axiom-windows-x64.exe", "download_count": 62},
                {"name": "axiom_amd64.deb", "download_count": 4},
                {"name": "axiom-x86_64.pkg.tar.zst", "download_count": 8},
                {"name": "SHA256SUMS.txt", "download_count": 14}]},
            {"prerelease": True, "assets": [
                {"name": "Axiom-windows-x64.exe", "download_count": 4},
                {"name": "VERSION", "download_count": 71},
                {"name": "bad.exe", "download_count": "много"}]},
            "мусор",
        ]
        got = stats.count_downloads(releases)
        self.assertEqual((got["total"], got["release"], got["beta"]), (78, 74, 4))
        self.assertEqual(got["kinds"], {"Windows": 66, ".deb": 4, "Arch": 8})
        stats.DOWNLOADS.clear()
        self.assertIn("Скачали с GitHub", self.request("GET", f"/d/{KEY}")[1])
        stats.DOWNLOADS.update(got)
        self.addCleanup(stats.DOWNLOADS.clear)
        page = self.request("GET", f"/d/{KEY}")[1]
        self.assertIn(">78<", page)
        self.assertIn("Windows 66", page)

    def test_unknown_paths(self):
        self.assertEqual(self.request("POST", "/x", report())[0], 404)
        self.assertEqual(self.request("GET", "/r")[0], 404)
        # Лимит скачивания бета-файлов — не путь: отчёт туда не примут.
        self.assertEqual(self.request("POST", "/b", report())[0], 404)
        self.assertEqual(self.request("POST", "/beta-files", report())[0], 404)
        self.assertEqual(self.rows(), [])

    # ---------- закрытая бета ----------

    def beta_app(self, token="b" * 32, **over):
        app = {"t": token, "contact": "@tester", "about": "Хочу помочь", "v": "0.6.3", "os": "windows"}
        app.update(over)
        return app

    def beta_files(self, files):
        root = tempfile.mkdtemp(dir=self.tmp.name)
        os.environ["AXIOM_STATS_BETA"] = root
        self.addCleanup(os.environ.pop, "AXIOM_STATS_BETA", None)
        for name, data in files.items():
            with open(os.path.join(root, name), "wb") as f:
                f.write(data)
        return root

    def beta_id(self, contact="@tester"):
        con = stats.db()
        row = con.execute("SELECT id FROM beta WHERE contact=?", (contact,)).fetchone()
        con.close()
        return row[0]

    def decide(self, id_, action):
        return self.request("POST", f"/d/{KEY}/beta", f"id={id_}&do={action}",
                            headers={"Content-Type": "application/x-www-form-urlencoded"})[0]

    def test_beta_application_is_approved_from_the_dashboard(self):
        token = secrets.token_hex(16)
        self.beta_files({"VERSION": b"0.6.3-beta.400\nabc\n", "Axiom-windows-x64.exe": b"MZ beta"})
        auth = {"Authorization": f"Bearer {token}"}
        # До заявки: ключа сервер не знает.
        self.assertEqual(json.loads(self.request("POST", "/bs", {"t": token})[1]), {"status": "none"})
        self.assertEqual(self.request("GET", "/b/VERSION", headers=auth)[0], 401)
        st, body, _ = self.request("POST", "/ba", self.beta_app(token, contact="@one"))
        self.assertEqual((st, json.loads(body)), (200, {"status": "pending"}))
        # Ждёт решения — сборок не дают.
        self.assertEqual(self.request("GET", "/b/VERSION", headers=auth)[0], 403)
        # Ключ в базе — только хэшем.
        con = stats.db()
        keys = [r[0] for r in con.execute("SELECT key FROM beta")]
        con.close()
        self.assertNotIn(token, keys)
        page = self.request("GET", f"/d/{KEY}/beta")[1]
        self.assertIn("@one", page)
        self.assertNotIn(token, page)
        tile = '<div class="l">Бетатестеры</div><div class="n">{}</div>'
        self.assertIn(tile.format(0), self.request("GET", f"/d/{KEY}")[1])
        self.assertEqual(self.decide(self.beta_id("@one"), "approve"), 303)
        # Пустили — на панели бетатестеров на одного больше.
        self.assertIn(tile.format(1), self.request("GET", f"/d/{KEY}")[1])
        self.assertEqual(json.loads(self.request("POST", "/bs", {"t": token})[1]), {"status": "approved"})
        st, body, _ = self.request("GET", "/b/VERSION", headers=auth)
        self.assertEqual((st, body), (200, "0.6.3-beta.400\nabc\n"))
        self.assertEqual(self.request("GET", "/b/Axiom-windows-x64.exe", headers=auth)[1], "MZ beta")
        # Чужой ключ и файл не из списка — нет.
        self.assertEqual(self.request("GET", "/b/VERSION",
                                      headers={"Authorization": "Bearer " + "c" * 32})[0], 401)
        self.assertEqual(self.request("GET", "/b/stats.db", headers=auth)[0], 404)
        self.assertEqual(self.request("GET", "/b/..%2Fstats.db", headers=auth)[0], 404)
        # Одобренную заявку повторной подачей не сбросить в «ждёт».
        self.request("POST", "/ba", self.beta_app(token, contact="@one"))
        self.assertEqual(json.loads(self.request("POST", "/bs", {"t": token})[1]), {"status": "approved"})
        # Отозвали — снова 403.
        self.assertEqual(self.decide(self.beta_id("@one"), "revoke"), 303)
        self.assertEqual(self.request("GET", "/b/VERSION", headers=auth)[0], 403)
        self.assertIn(tile.format(0), self.request("GET", f"/d/{KEY}")[1])

    def test_former_tester_leaves_a_telegram_nick(self):
        token = secrets.token_hex(16)
        app = self.beta_app(token, contact="@old_tester", about="Был в открытой бете", former=True)
        self.assertEqual(self.request("POST", "/ba", app)[0], 200)
        page = self.request("GET", f"/d/{KEY}/beta")[1]
        self.assertIn('href="https://t.me/old_tester"', page)
        self.assertIn("был в открытой бете", page)
        # Не ник — без ссылки; «former» — только настоящий true.
        self.request("POST", "/ba", self.beta_app(secrets.token_hex(16), contact='"><script>',
                                                  former="yes"))
        page = self.request("GET", f"/d/{KEY}/beta")[1]
        self.assertNotIn("<script>", page.split("<script nonce")[0])
        self.assertEqual(page.count("был в открытой бете</span>"), 1)

    def test_rejected_can_apply_again_revoked_cannot(self):
        a, b = secrets.token_hex(16), secrets.token_hex(16)
        self.request("POST", "/ba", self.beta_app(a, contact="@a"))
        self.request("POST", "/ba", self.beta_app(b, contact="@b"))
        self.decide(self.beta_id("@a"), "reject")
        self.decide(self.beta_id("@b"), "revoke")
        self.assertEqual(json.loads(self.request("POST", "/ba", self.beta_app(a, contact="@a"))[1]),
                         {"status": "pending"})
        self.assertEqual(json.loads(self.request("POST", "/ba", self.beta_app(b, contact="@b"))[1]),
                         {"status": "revoked"})

    def test_bad_beta_requests_are_refused(self):
        for bad in (self.beta_app("short"), self.beta_app(contact=""), self.beta_app(contact=5),
                    self.beta_app(v="latest"), self.beta_app(os="dos"), ["x"]):
            self.assertEqual(self.request("POST", "/ba", bad)[0], 400, bad)
        self.assertEqual(self.request("POST", "/bs", {"t": "zz"})[0], 400)
        # Длинное обрезается, а не ломает заявку.
        token = secrets.token_hex(16)
        st, _, _ = self.request("POST", "/ba", self.beta_app(token, contact="x" * 900, about="я" * 2500))
        self.assertEqual(st, 200)
        con = stats.db()
        contact, about = con.execute("SELECT contact, about FROM beta WHERE key=?",
                                     (stats.beta_key(token),)).fetchone()
        con.close()
        self.assertEqual((len(contact), len(about)), (stats.MAX_BETA_CONTACT, stats.MAX_BETA_ABOUT))
        # Решения — только с ключом панели.
        self.assertEqual(self.request("POST", "/d/wrong/beta", "id=1&do=approve",
                                      headers={"Content-Type": "application/x-www-form-urlencoded"})[0], 404)
        self.assertEqual(self.request("GET", "/d/wrong/beta")[0], 404)

    def test_beta_applications_are_rate_limited(self):
        codes = [self.request("POST", "/ba", self.beta_app(secrets.token_hex(16)), ip="203.0.113.9")[0]
                 for _ in range(7)]
        self.assertEqual(codes.count(200), 5)
        self.assertEqual(codes[-1], 429)

    def test_ci_uploads_beta_files_with_its_key(self):
        root = self.beta_files({})
        stats.BETA_UPLOAD = "u" * 40
        self.addCleanup(setattr, stats, "BETA_UPLOAD", "")
        good = {"Authorization": "Bearer " + "u" * 40, "Content-Type": "application/octet-stream"}
        self.assertEqual(self.request("PUT", "/bu/VERSION", "0.6.3-beta.401\n", headers=good)[0], 204)
        with open(os.path.join(root, "VERSION"), encoding="utf-8") as f:
            self.assertEqual(f.read(), "0.6.3-beta.401\n")
        self.assertEqual(self.request("GET", "/bu/VERSION", headers=good)[1], "0.6.3-beta.401\n")
        bad = dict(good, Authorization="Bearer " + "x" * 40)
        self.assertEqual(self.request("PUT", "/bu/VERSION", "evil", headers=bad)[0], 404)
        self.assertEqual(self.request("GET", "/bu/VERSION", headers=bad)[0], 404)
        self.assertEqual(self.request("PUT", "/bu/evil.sh", "x", headers=good)[0], 404)
        self.assertEqual(os.listdir(root), ["VERSION"])

    # ---------- панель ----------

    def test_dashboard_and_report_page_escape_everything(self):
        evil = report(
            version="0.5.4", kind="user",
            text='<script>alert(1)</script>\n<img src=x onerror="alert(2)">',
            log='</pre><script>alert(3)</script>&amp;')
        self.assertEqual(self.request("POST", "/r", evil)[0], 204)
        con = stats.db()
        rid = con.execute("SELECT MAX(id) FROM reports").fetchone()[0]
        con.close()

        status, page, resp = self.request("GET", f"/d/{KEY}")
        self.assertEqual(status, 200)
        self.assertIn("Отчёты", page)
        # Вкладки и ссылка на админку магазина — без Referer: ключ панели в адресе не утечёт.
        self.assertIn('href="#reports" data-tab="reports"', page)
        self.assertIn('rel="noopener noreferrer"', page)
        self.assertIn("&lt;script&gt;alert(1)&lt;/script&gt;", page)
        self.assertNotIn("<script>alert", page)
        self.assertIn(f"/d/{KEY}/r/{rid}", page)
        self.check_headers(resp, page)

        status, page, resp = self.request("GET", f"/d/{KEY}/r/{rid}")
        self.assertEqual(status, 200)
        self.assertIn("&lt;script&gt;alert(1)&lt;/script&gt;", page)
        self.assertIn("&lt;img src=x onerror=&quot;alert(2)&quot;&gt;", page)
        self.assertIn("&lt;/pre&gt;&lt;script&gt;alert(3)&lt;/script&gt;&amp;amp;", page)
        self.assertNotIn("<script>alert", page)
        self.assertNotIn("<img", page)
        self.check_headers(resp, page)

    def check_headers(self, resp, page):
        csp = resp.getheader("Content-Security-Policy") or ""
        self.assertIn("default-src 'none'", csp)
        self.assertEqual(resp.getheader("Referrer-Policy"), "no-referrer")
        # Каждый скрипт страницы — с одноразовым nonce из заголовка.
        nonce = csp.split("'nonce-")[1].split("'")[0]
        self.assertEqual(page.count("<script"), page.count(f'<script nonce="{nonce}">'))

    def test_report_page_needs_the_key_and_an_existing_id(self):
        self.assertEqual(self.request("POST", "/r", report())[0], 204)
        self.assertEqual(self.request("GET", "/d/wrong/r/1")[0], 404)
        self.assertEqual(self.request("GET", f"/d/{KEY}/r/999999")[0], 404)
        self.assertEqual(self.request("GET", f"/d/{KEY}/r/abc")[0], 404)
        self.assertEqual(self.request("GET", f"/d/{KEY}x")[0], 404)

    def test_first_line_skips_the_about_line(self):
        self.assertEqual(stats.first_line("Axiom 0.5.4 · Windows · WebView2\n\nПаника: x"), "Паника: x")
        self.assertEqual(stats.first_line("  \nВкладка не грузится\nподробности"), "Вкладка не грузится")
        self.assertEqual(stats.first_line(""), "")

    # ---------- ответы человеку ----------

    TOKEN = "0123456789abcdef0123456789abcdef"

    def last_id(self):
        con = stats.db()
        rid = con.execute("SELECT MAX(id) FROM reports").fetchone()[0]
        con.close()
        return rid

    def answer(self, rid, key=KEY, **fields):
        from urllib.parse import urlencode
        return self.request("POST", f"/d/{key}/r/{rid}", urlencode(fields),
                            headers={"Content-Type": "application/x-www-form-urlencoded"})

    def ask(self, *tokens):
        status, body, _ = self.request("POST", "/a", {"t": list(tokens)})
        self.assertEqual(status, 200, body)
        return json.loads(body)["answers"]

    def test_only_user_messages_keep_a_valid_answer_token(self):
        cases = [("user", self.TOKEN, self.TOKEN), ("crash", self.TOKEN, None),
                 ("user", "XYZ", None), ("user", 5, None), ("user", None, None)]
        for kind, token, kept in cases:
            self.assertEqual(self.request("POST", "/r", report(kind=kind, token=token))[0], 204)
            con = stats.db()
            got = con.execute("SELECT token FROM reports WHERE id=?", (self.last_id(),)).fetchone()[0]
            con.close()
            self.assertEqual(got, kept, (kind, token))

    def test_answer_reaches_the_browser_once_posted(self):
        self.assertEqual(self.request("POST", "/r", report(kind="user", token=self.TOKEN))[0], 204)
        rid = self.last_id()
        other = "f" * 32
        self.assertEqual(self.ask(self.TOKEN, other), {})
        status, page, resp = self.request("GET", f"/d/{KEY}/r/{rid}")
        self.assertIn("Ответ человеку", page)
        self.assertIn("form-action 'self'", resp.getheader("Content-Security-Policy"))
        self.assertIn("ждёт ответа", self.request("GET", f"/d/{KEY}")[1])

        status, _, resp = self.answer(rid, s="fixed", v="0.6.1-beta.150", text="Сделали <b>кнопку</b>")
        self.assertEqual(status, 303)
        self.assertEqual(resp.getheader("Location"), f"/d/{KEY}/r/{rid}")
        page = self.request("GET", f"/d/{KEY}/r/{rid}")[1]
        self.assertIn("ещё не забрал", page)
        self.assertIn("Сделали &lt;b&gt;кнопку&lt;/b&gt;", page)

        got = self.ask(self.TOKEN, other)
        self.assertEqual(list(got), [self.TOKEN])
        self.assertEqual(got[self.TOKEN]["s"], "fixed")
        self.assertEqual(got[self.TOKEN]["v"], "0.6.1-beta.150")
        self.assertEqual(got[self.TOKEN]["text"], "Сделали <b>кнопку</b>")
        self.assertTrue(got[self.TOKEN]["at"])
        self.assertIn("Браузер забрал ответ", self.request("GET", f"/d/{KEY}/r/{rid}")[1])
        self.assertIn("исправлено ✓", self.request("GET", f"/d/{KEY}")[1])

        # Исправленный ответ уходит снова, с новым временем; «убрать» — пропадает.
        self.assertEqual(self.answer(rid, s="reply", text="Уточните, пожалуйста")[0], 303)
        self.assertEqual(self.ask(self.TOKEN)[self.TOKEN]["s"], "reply")
        self.assertEqual(self.answer(rid, s="fixed", do="clear")[0], 303)
        self.assertEqual(self.ask(self.TOKEN), {})

    def test_bad_answers_are_refused(self):
        self.assertEqual(self.request("POST", "/r", report(kind="user", token=self.TOKEN))[0], 204)
        rid = self.last_id()
        self.assertEqual(self.request("POST", "/r", report(kind="user"))[0], 204)
        no_token = self.last_id()
        self.assertEqual(self.request("POST", "/r", report(kind="crash", token=self.TOKEN))[0], 204)
        crash = self.last_id()
        self.assertEqual(self.answer(rid, key="wrong", s="fixed")[0], 404)
        # На старое сообщение (без ключа) ответить можно: его браузер узнает его по журналу.
        self.assertEqual(self.answer(no_token, s="fixed")[0], 303)
        self.assertEqual(self.answer(no_token, s="fixed", do="clear")[0], 303)
        self.assertEqual(self.answer(999999, s="fixed")[0], 404)
        for fields in ({"s": "hack"}, {"s": "reply"}, {"s": "fixed", "v": "0.6"},
                       {"s": "fixed", "text": "x" * (stats.MAX_ANSWER_TEXT + 1)}):
            status, page, _ = self.answer(rid, **fields)
            self.assertEqual(status, 400, fields)
            self.assertIn('class="err"', page)
        self.assertIn("только на сообщение человека", self.answer(crash, s="fixed")[1])
        self.assertIn("ещё не давал ключа", self.request("GET", f"/d/{KEY}/r/{no_token}")[1])
        self.assertEqual(self.ask(self.TOKEN), {})

    def test_bad_answer_questions_are_refused(self):
        bad = [{"t": "x"}, {"t": ["XYZ"]}, {"t": [5]}, {"t": ["a" * 32] * (stats.MAX_ASK + 1)},
               [self.TOKEN], {"old": 1}, {"c": [{"id": "1", "p": "x"}]}, {"c": [{"id": True, "p": "x"}]},
               {"c": [{"id": 1, "p": "x" * (stats.MAX_CLAIM_TEXT + 1)}]},
               {"c": [{"id": 1, "p": "x"}] * (stats.MAX_CLAIMS + 1)}]
        for body in bad:
            self.assertEqual(self.request("POST", "/a", body)[0], 400, repr(body)[:60])
        self.assertEqual(self.request("GET", "/a")[0], 404)

    # ---------- старые сообщения: без ключа, узнаются по журналу ----------

    HEADS = [f"=== Axiom 0.6.1-beta.14{i} · windows · 2026-11-26 1{i}:00:0{i} UTC ===" for i in range(4)]

    def ask_full(self, **body):
        status, text, _ = self.request("POST", "/a", body)
        self.assertEqual(status, 200, text)
        return json.loads(text)

    def test_old_message_is_claimed_by_its_journal(self):
        log = "\n".join(f"\n{h}\nсистема: Windows 11" for h in self.HEADS) + "\nещё строка\n"
        text = "Axiom 0.6.1-beta.143 · Windows 11 · WebView2 158\n\nДобавьте «Что нового»"
        self.assertEqual(self.request("POST", "/r", report(kind="user", text=text, log=log))[0], 204)
        rid = self.last_id()
        # Без ответа старых сообщений в списке нет; с ответом — только хэши, без текста.
        self.assertEqual(self.ask_full(old=True)["old"], [])
        self.assertIn("ждёт ответа", self.request("GET", f"/d/{KEY}")[1])
        self.assertEqual(self.answer(rid, s="fixed", v="0.6.1-beta.152", text="Сделали")[0], 303)
        self.assertIn("Браузер ещё не узнал", self.request("GET", f"/d/{KEY}/r/{rid}")[1])
        reply = self.ask_full(old=True)
        self.assertNotIn("Что нового", json.dumps(reply, ensure_ascii=False))
        self.assertNotIn("old", self.ask_full())
        [entry] = reply["old"]
        self.assertEqual((entry["id"], entry["k"]), (rid, 3))
        right = "h|" + "\n".join(self.HEADS[-3:])
        self.assertEqual(entry["h"], [stats.fp_hash(entry["s"], right)])

        # Чужой журнал не подходит; свой — выдаёт ключ, ответ и текст сообщения, один раз.
        wrong = "h|" + "\n".join(self.HEADS[:3])
        self.assertEqual(self.ask_full(c=[{"id": rid, "p": wrong}])["claimed"], {})
        got = self.ask_full(c=[{"id": rid, "p": right}])["claimed"][str(rid)]
        self.assertTrue(stats.TOKEN_RE.fullmatch(got["token"]))
        self.assertEqual((got["msg"], got["s"], got["v"], got["text"]),
                         ("Добавьте «Что нового»", "fixed", "0.6.1-beta.152", "Сделали"))
        self.assertTrue(got["sent"].startswith("20"))
        self.assertEqual(self.ask_full(c=[{"id": rid, "p": right}])["claimed"], {})
        self.assertEqual(self.ask_full(old=True)["old"], [])
        # Дальше — как новое сообщение: по ключу, с отметкой «забрал».
        self.assertEqual(self.ask(got["token"])[got["token"]]["text"], "Сделали")
        self.assertIn("исправлено ✓", self.request("GET", f"/d/{KEY}")[1])

    def test_old_message_without_journal_is_found_by_system_and_hour(self):
        text = "Axiom 0.6.1-beta.137 · Windows 11 (сборка 26200) · WebView2 158\n\nбез журнала"
        self.assertEqual(self.request("POST", "/r", report(kind="user", text=text, log=""))[0], 204)
        rid = self.last_id()
        self.assertEqual(self.answer(rid, s="reply", text="Уточните")[0], 303)
        [entry] = self.ask_full(old=True)["old"]
        self.assertEqual(entry["k"], 0)
        con = stats.db()
        at = con.execute("SELECT at FROM reports WHERE id=?", (rid,)).fetchone()[0]
        con.close()
        right = f"a|{text.splitlines()[0]}|{at[:13]}"
        self.assertEqual(entry["h"], [stats.fp_hash(entry["s"], right)])
        self.assertIn("менее надёжно", self.request("GET", f"/d/{KEY}/r/{rid}")[1])
        self.assertEqual(self.ask_full(c=[{"id": rid, "p": right}])["claimed"][str(rid)]["msg"], "без журнала")

    def test_salt_depends_on_the_dashboard_key(self):
        self.assertNotEqual(stats.old_salt(1), stats.old_salt(2))
        saved = stats.KEY
        stats.KEY = "other"
        try:
            other = stats.old_salt(1)
        finally:
            stats.KEY = saved
        self.assertNotEqual(other, stats.old_salt(1))

    # ---------- ограничение частоты ----------

    def test_reports_are_rate_limited_per_ip(self):
        rate = stats.LIMITS["/r"][0]
        for i in range(rate):
            self.assertEqual(self.request("POST", "/r", report(), ip="203.0.113.7")[0], 204, i)
        self.assertEqual(self.request("POST", "/r", report(), ip="203.0.113.7")[0], 429)
        # Другой адрес лимит не задевает.
        self.assertEqual(self.request("POST", "/r", report(), ip="203.0.113.8")[0], 204)
        self.assertEqual(len(self.rows()), rate + 1)
        # Неверные запросы тоже тратят жетоны: перебором лимит не обойти.
        for _ in range(rate):
            self.request("POST", "/r", report(kind="bad"), ip="203.0.113.11")
        self.assertEqual(self.request("POST", "/r", report(), ip="203.0.113.11")[0], 429)

    def test_pings_are_rate_limited_per_ip(self):
        rate = stats.LIMITS["/p"][0]
        ping = {"v": "0.5.4", "os": "linux", "d": False}
        for i in range(rate):
            self.assertEqual(self.request("POST", "/p", ping, ip="203.0.113.9")[0], 204, i)
        self.assertEqual(self.request("POST", "/p", ping, ip="203.0.113.9")[0], 429)
        self.assertEqual(self.request("POST", "/p", ping, ip="203.0.113.10")[0], 204)

    def test_forwarded_for_is_trusted_only_from_caddy(self):
        self.assertEqual(stats.client_ip("127.0.0.1", "203.0.113.1"), "203.0.113.1")
        # Caddy дописывает настоящий адрес последним: подставленный клиентом не в счёт.
        self.assertEqual(stats.client_ip("127.0.0.1", "1.1.1.1, 203.0.113.2"), "203.0.113.2")
        self.assertEqual(stats.client_ip("127.0.0.1", ""), "127.0.0.1")
        self.assertEqual(stats.client_ip("198.51.100.5", "203.0.113.3"), "198.51.100.5")

    def test_limiter_refills_over_time(self):
        now = [1000.0]
        lim = stats.Limiter(2, 10, clock=lambda: now[0])
        self.assertTrue(lim.allow("a"))
        self.assertTrue(lim.allow("a"))
        self.assertFalse(lim.allow("a"))
        self.assertTrue(lim.allow("b"))
        now[0] += 5  # полжетона в секунду → ровно один
        self.assertTrue(lim.allow("a"))
        self.assertFalse(lim.allow("a"))
        # IP в памяти — только хэшем.
        self.assertNotIn("a", lim.buckets)

    # ---------- хранение ----------

    def test_report_table_is_bounded(self):
        old = stats.MAX_REPORTS
        stats.MAX_REPORTS = 5
        try:
            for i in range(8):
                self.assertTrue(stats.store_report(stats.check_report(report(text=f"r{i}"))))
        finally:
            stats.MAX_REPORTS = old
        self.assertEqual([r[3] for r in self.rows()], [f"r{i}" for i in range(3, 8)])

    # ---------- /rf: отчёт с файлами ----------

    PNG = b"\x89PNG\r\n\x1a\n" + bytes(range(40))
    MP4 = b"\0\0\0\x18ftypisom" + b"\0" * 100
    EXE = b"MZ\x90\0\x03\0\0\0" + b"\0" * 20

    def files_body(self, files, **over):
        payload = report(kind="user", files=[{"name": n, "size": len(b)} for n, b in files])
        payload.update(over)
        return json.dumps(payload).encode() + b"\n" + b"".join(b for _, b in files)

    def post_files(self, body, **kw):
        return self.request("POST", "/rf", body,
                            headers={"Content-Type": "application/x-axiom-report"}, **kw)

    def last_id(self):
        con = stats.db()
        rid = con.execute("SELECT MAX(id) FROM reports").fetchone()[0]
        con.close()
        return rid

    def stored_files(self, rid):
        con = stats.db()
        rows = con.execute("SELECT n, name, type, size, gone FROM report_files WHERE report=? ORDER BY n",
                           (rid,)).fetchall()
        con.close()
        return rows

    def test_report_with_files_is_stored_and_shown(self):
        text = "журнал <b>1</b>\nстрока 2\n".encode()
        body = self.files_body([("C:\\Users\\x\\снимок.png", self.PNG), ("видео.mp4", self.MP4),
                                ("app.exe", self.EXE), ("лог.txt", text)])
        self.assertEqual(self.post_files(body)[0], 204)
        rid = self.last_id()
        # Незнакомый тип (exe) не сохранён, остальные — с типом по байтам.
        self.assertEqual(self.stored_files(rid), [
            (0, "снимок.png", "image/png", len(self.PNG), 0),
            (1, "видео.mp4", "video/mp4", len(self.MP4), 0),
            (3, "лог.txt", "text/plain; charset=utf-8", len(text), 0),
        ])
        self.assertFalse(os.path.exists(stats.file_path(rid, 2)))
        with open(stats.file_path(rid, 0), "rb") as f:
            self.assertEqual(f.read(), self.PNG)

        status, page, resp = self.request("GET", f"/d/{KEY}/r/{rid}")
        self.assertEqual(status, 200)
        base = f"/d/{KEY}/r/{rid}/f"
        self.assertIn(f'<img src="{base}/0"', page)
        self.assertIn(f'<video src="{base}/1" controls', page)
        self.assertIn("журнал &lt;b&gt;1&lt;/b&gt;", page)
        self.assertIn(f'href="{base}/3?dl=1"', page)
        self.assertIn("img-src 'self'; media-src 'self'", resp.getheader("Content-Security-Policy"))
        self.check_headers(resp, page)
        _, dash, _ = self.request("GET", f"/d/{KEY}")
        self.assertIn("📎3</span>", dash)

        status, data, resp = self.request("GET", f"{base}/0")
        self.assertEqual(status, 200)
        self.assertEqual(resp.getheader("Content-Type"), "image/png")
        self.assertEqual(resp.getheader("X-Content-Type-Options"), "nosniff")
        self.assertIn("sandbox", resp.getheader("Content-Security-Policy"))
        self.assertTrue(resp.getheader("Content-Disposition").startswith("inline;"))
        self.assertIn("filename*=UTF-8''%D1%81%D0%BD%D0%B8%D0%BC%D0%BE%D0%BA.png",
                      resp.getheader("Content-Disposition"))
        _, _, resp = self.request("GET", f"{base}/3?dl=1")
        self.assertTrue(resp.getheader("Content-Disposition").startswith("attachment;"))
        # Без ключа, чужой номер и незнакомый тип — нет.
        self.assertEqual(self.request("GET", f"/d/wrong/r/{rid}/f/0")[0], 404)
        self.assertEqual(self.request("GET", f"{base}/2")[0], 404)
        self.assertEqual(self.request("GET", f"/d/{KEY}/r/{rid + 1}/f/0")[0], 404)

    def raw_get(self, path, headers):
        con = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        con.request("GET", path, headers=headers)
        resp = con.getresponse()
        data = resp.read()
        con.close()
        return resp, data

    def test_video_can_be_seeked(self):
        self.assertEqual(self.post_files(self.files_body([("v.mp4", self.MP4)]))[0], 204)
        path = f"/d/{KEY}/r/{self.last_id()}/f/0"
        resp, data = self.raw_get(path, {"Range": "bytes=10-19"})
        self.assertEqual(resp.status, 206)
        self.assertEqual(resp.getheader("Content-Range"), f"bytes 10-19/{len(self.MP4)}")
        self.assertEqual(data, self.MP4[10:20])
        resp, data = self.raw_get(path, {"Range": "bytes=-5"})
        self.assertEqual((resp.status, data), (206, self.MP4[-5:]))
        resp, data = self.raw_get(path, {"Range": "bytes=100-"})
        self.assertEqual((resp.status, data), (206, self.MP4[100:]))
        resp, _ = self.raw_get(path, {"Range": "bytes=5000-"})
        self.assertEqual(resp.status, 416)
        resp, data = self.raw_get(path, {"Range": "pages=1"})
        self.assertEqual((resp.status, data), (200, self.MP4))

    def test_bad_file_reports_are_rejected(self):
        good = [("a.png", self.PNG)]
        payload = json.loads(self.files_body(good).split(b"\n")[0])
        bad = [
            # Размеры не сходятся с телом.
            self.files_body(good) + b"x",
            self.files_body(good)[:-1],
            # Без списка, пустой, слишком длинный, неверные записи.
            json.dumps(report()).encode() + b"\n" + self.PNG,
            self.files_body([]),
            self.files_body([("f.png", self.PNG)] * (stats.MAX_FILES + 1)),
            json.dumps({**payload, "files": [{"name": "a.png", "size": True}]}).encode() + b"\n" + b"x",
            json.dumps({**payload, "files": [{"name": 5, "size": 1}]}).encode() + b"\n" + b"x",
            json.dumps({**payload, "files": ["a.png"]}).encode() + b"\n" + b"x",
            # Сам отчёт неверный или без перевода строки после него.
            self.files_body(good, kind="hack"),
            json.dumps(payload).encode() + self.PNG,
            b"\n" + self.PNG,
        ]
        for body in bad:
            self.assertEqual(self.post_files(body)[0], 400, body[:120])
        self.assertEqual(self.rows(), [])
        self.assertEqual(self.tmp_dirs(), [])

    def test_unfinished_upload_leaves_nothing(self):
        import io
        files = [("a.png", 48), ("b.png", 48)]
        self.assertIsNone(stats.receive_files(io.BytesIO(self.PNG + b"\x89PNG"), files, True))
        self.assertEqual(self.tmp_dirs(), [])

    def tmp_dirs(self):
        root = stats.files_root()
        return [n for n in os.listdir(root) if n.startswith("tmp-")] if os.path.isdir(root) else []

    def test_files_have_a_byte_limit_per_ip(self):
        body = self.files_body([("a.png", self.PNG)] * 2)
        # Хватает на один такой отчёт, но не на два.
        stats.FILE_BYTES = stats.Limiter(len(body) * 3 // 2, 3600)
        self.assertEqual(self.post_files(body, ip="203.0.113.20")[0], 204)
        self.assertEqual(self.post_files(body, ip="203.0.113.20")[0], 429)
        self.assertEqual(self.post_files(body, ip="203.0.113.21")[0], 204)

    def test_old_files_go_first_when_space_runs_out(self):
        saved = stats.FILES_KEEP_BYTES, stats.MAX_REPORTS
        stats.FILES_KEEP_BYTES = 3 * len(self.PNG)
        try:
            self.assertEqual(self.post_files(self.files_body([("1.png", self.PNG)] * 2))[0], 204)
            first = self.last_id()
            self.assertEqual(self.post_files(self.files_body([("2.png", self.PNG)] * 2))[0], 204)
            # Четыре файла в место на три: ушёл самый старый, отчёт остался.
            self.assertEqual([r[4] for r in self.stored_files(first)], [1, 0])
            self.assertFalse(os.path.exists(stats.file_path(first, 0)))
            self.assertIn("удалён", self.request("GET", f"/d/{KEY}/r/{first}")[1])
            self.assertEqual(self.request("GET", f"/d/{KEY}/r/{first}/f/0")[0], 404)
            # Удалённый отчёт уносит и свою папку.
            stats.MAX_REPORTS = 1
            stats.store_report(stats.check_report(report()))
            self.assertEqual(self.stored_files(first), [])
            self.assertFalse(os.path.exists(os.path.join(stats.files_root(), str(first))))
        finally:
            stats.FILES_KEEP_BYTES, stats.MAX_REPORTS = saved

    def test_low_disk_keeps_the_report_without_files(self):
        saved = stats.room_for
        stats.room_for = lambda n: False
        try:
            self.assertEqual(self.post_files(self.files_body([("a.png", self.PNG)]))[0], 204)
        finally:
            stats.room_for = saved
        rid = self.last_id()
        self.assertEqual(self.stored_files(rid), [])
        self.assertIn("Файлы не сохранены", self.rows()[-1][3])

    def test_sniff_knows_only_what_the_dashboard_shows(self):
        self.assertEqual(stats.sniff(b"\xff\xd8\xff\xe0"), "image/jpeg")
        self.assertEqual(stats.sniff(b"RIFF\0\0\0\0WEBPVP8 "), "image/webp")
        self.assertEqual(stats.sniff(b"\0\0\0\x14ftypqt  "), "video/mp4")
        self.assertEqual(stats.sniff(b"\0\0\0\x1cftypavif"), "image/avif")
        self.assertIsNone(stats.sniff(b"\0\0\0\x18ftypheic"))
        self.assertEqual(stats.sniff(b"\x1a\x45\xdf\xa3\x9f\x42\x82\x84webm"), "video/webm")
        self.assertEqual(stats.sniff(b"\x1a\x45\xdf\xa3\x9f\x42\x82\x88matroska"), "video/x-matroska")
        self.assertEqual(stats.sniff("ёж".encode()[:3]), "text/plain; charset=utf-8")
        self.assertEqual(stats.sniff(b"\x1b[31mred\x1b[0m\r\n"), "text/plain; charset=utf-8")
        for bad in (b"", b"PK\x03\x04", b"%PDF-1.7\n\xe2\xe3\xcf\xd3\x00", b"\xff\xfeh\0i\0"):
            self.assertIsNone(stats.sniff(bad), bad)
        self.assertEqual(stats.clean_name("C:\\Users\\x\\a\u202e.png"), "a.png")
        self.assertEqual(stats.clean_name(" /tmp/ "), "файл")

    def test_migration_adds_reports_to_an_old_database(self):
        path = os.path.join(self.tmp.name, "old.db")
        con = sqlite3.connect(path)
        con.execute("""CREATE TABLE hits(day TEXT, v TEXT, os TEXT, pings INTEGER DEFAULT 0,
            dau INTEGER DEFAULT 0, wau INTEGER DEFAULT 0, mau INTEGER DEFAULT 0,
            installs INTEGER DEFAULT 0, PRIMARY KEY(day, v, os))""")
        con.execute("INSERT INTO hits(day, v, os, pings, dau) VALUES('2026-11-01','0.3.0','windows',3,2)")
        con.commit()
        con.close()
        saved = stats.DB
        stats.DB = path
        try:
            stats.init()
            stats.init()  # повторный запуск ничего не ломает
            con = stats.db()
            tables = {r[0] for r in con.execute("SELECT name FROM sqlite_master WHERE type='table'")}
            vdau = con.execute("SELECT vdau FROM hits").fetchone()[0]
            beta = con.execute(f"SELECT {', '.join(stats.BETA_COLS)} FROM hits").fetchone()
            con.close()
        finally:
            stats.DB = saved
        self.assertTrue({"hits", "recent", "reports", "report_files"} <= tables)
        self.assertEqual(vdau, 2)
        self.assertEqual(beta, (0,) * len(stats.BETA_COLS))


class Online(unittest.TestCase):
    """«Сейчас» и столбики по часам: сколько браузеров открыто, а не сколько отметок."""

    NOW = stats.datetime(2026, 11, 26, 18, 8, tzinfo=stats.timezone.utc)

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.saved = stats.DB, stats.utcnow
        stats.DB = os.path.join(self.tmp.name, "online.db")
        stats.init()

    def tearDown(self):
        stats.DB, stats.utcnow = self.saved
        self.tmp.cleanup()

    def ping(self, hh, mm, **flags):
        at = self.NOW.replace(hour=hh, minute=mm)
        stats.utcnow = lambda: at
        self.assertTrue(stats.record({"v": "0.6.1", "os": "windows", **flags}))

    def online(self):
        con, _ = stats.panel_db()
        try:
            return stats.online_now(con, self.NOW)
        finally:
            con.close()

    def test_restart_within_the_hour_does_not_count(self):
        self.ping(17, 15, d=True, o=True)
        self.ping(17, 40, up=True, vd=True, o=False)  # тот же человек обновился
        self.ping(17, 50, d=True, o=True)
        self.assertEqual(self.online(), 2)

    def test_old_browsers_without_the_flag_count_every_ping(self):
        self.ping(17, 15, d=True)
        self.ping(17, 40, up=True)
        self.assertEqual(self.online(), 1, "но не больше, чем людей сегодня")
        self.ping(17, 45, d=True)
        self.assertEqual(self.online(), 2)
        self.ping(17, 55, d=True)
        self.assertEqual(self.online(), 3)

    def test_window_is_one_hour_not_seventy_minutes(self):
        # В 18:08 граница часа — 17:08: из ячейки 17:00–17:10 идут две десятых.
        for _ in range(5):
            self.ping(17, 3, d=True, o=True)
        self.ping(17, 45, d=True, o=True)
        self.ping(16, 55, d=True, o=True)  # раньше часа — мимо
        self.assertEqual(self.online(), 2)

    def test_dashboard_shows_people_not_pings(self):
        self.ping(17, 15, d=True, o=True)
        for m in (20, 25, 30):
            self.ping(17, m, o=False)  # перезапуски
        stats.utcnow = lambda: self.NOW
        page = stats.dashboard()
        self.assertIn('<div class="n">≈1</div>', page)
        self.assertIn('data-fmt="hour-tip" data-n="1"', page)

    def test_withdrawn_0_7_0_counts_as_0_6_2(self):
        stats.utcnow = lambda: self.NOW
        for v, flags in (("0.7.0", {"vd": True, "up": True}), ("0.7.0", {"vd": True}),
                         ("0.6.2", {"vd": True, "up": True})):
            self.assertTrue(stats.record({"v": v, "os": "windows", "d": True, **flags}))
        page = stats.dashboard()
        self.assertNotIn("0.7.0", page)
        self.assertIn("<tr><td>0.6.2</td><td>3</td><td>2</td></tr>", page)

    def test_beta_pings_carry_their_number(self):
        stats.utcnow = lambda: self.NOW
        for v in ("0.6.3-beta.190", "0.6.3-beta.0", "0.6.3-rc.1", "0.6.3-beta.", "0.6.3-beta.1\n",
                  "0.6.3-beta.1234567890"):
            self.assertEqual(stats.record({"v": v, "os": "windows", "d": True}),
                             v == "0.6.3-beta.190", v)
        self.assertEqual(sorted(["0.6.4", "0.6.3-beta.9", "0.6.3", "0.6.3-beta.10"], key=stats.ver_key),
                         ["0.6.3", "0.6.3-beta.9", "0.6.3-beta.10", "0.6.4"])

    def test_old_betas_leave_the_version_table(self):
        yesterday = self.NOW - stats.timedelta(days=1)
        stats.utcnow = lambda: yesterday
        for v in ("0.6.3-beta.180", "0.6.3"):
            self.assertTrue(stats.record({"v": v, "os": "windows", "d": True, "vd": True, "up": True}))
        stats.utcnow = lambda: self.NOW
        self.assertTrue(stats.record({"v": "0.6.3-beta.181", "os": "linux", "d": True, "vd": True,
                                      "up": True}))
        page = stats.dashboard()
        self.assertNotIn("<tr><td>0.6.3-beta.180</td>", page, "вчерашняя бета, сегодня на ней никого")
        self.assertIn("<tr><td>0.6.3</td><td>0</td><td>1</td></tr>", page, "выпуск остаётся")
        self.assertIn("<tr><td>0.6.3-beta.181</td><td>1</td><td>1</td></tr>", page)
        self.assertLess(page.index("0.6.3-beta.181</td>"), page.index("<td>0.6.3</td>"))

    def test_beta_testers_are_the_approved_applications(self):
        stats.utcnow = lambda: self.NOW
        # Отметки «включил бету» остались от открытой беты — в счёт не идут.
        for os_ in ("windows", "linux"):
            self.assertTrue(stats.record({"v": "0.6.3-beta.200", "os": os_, "bd": True,
                                          "bw": True, "bm": True, "bj": True}))
        # Сейчас четверг 26 ноября 18:08 UTC: неделя — с 23-го, месяц — с 1-го.
        apps = (("approved", "2026-11-26T17:40:00Z"),  # проверял бету сегодня
                ("approved", "2026-11-26T00:00:00Z"),  # ровно в полночь — тоже сегодня
                ("approved", "2026-11-23T09:00:00Z"),  # на этой неделе
                ("approved", "2026-11-05T09:00:00Z"),  # в этом месяце
                ("approved", "2026-10-31T23:59:59Z"),  # с прошлого месяца не заходил
                ("approved", None),
                ("pending", "2026-11-26T18:00:00Z"),
                ("rejected", "2026-11-26T18:00:00Z"),
                ("revoked", "2026-11-26T18:00:00Z"))
        con = stats.db()
        with con:
            for i, (status, seen) in enumerate(apps):
                con.execute(
                    """INSERT INTO beta(key, at, v, os, contact, status, seen)
                       VALUES(?, '2026-11-20T10:00:00Z', '0.6.3', 'windows', ?, ?, ?)""",
                    (f"k{i}", f"@tester{i}", status, seen))
        con.close()
        page = stats.dashboard()
        self.assertIn('<div class="l">Бетатестеры</div><div class="n">6</div>', page)
        self.assertIn("заходили сегодня 2, за неделю 3, за месяц 4", page)
        self.assertIn("1 заявка ждёт решения</a>", page)

    def test_no_applications_no_beta_testers(self):
        stats.utcnow = lambda: self.NOW
        self.assertTrue(stats.record({"v": "0.6.3", "os": "windows", "bj": True, "bd": True}))
        page = stats.dashboard()
        self.assertIn('<div class="l">Бетатестеры</div><div class="n">0</div>', page)
        self.assertIn("заходили сегодня 0, за неделю 0, за месяц 0</div>", page)
        self.assertNotIn("решения</a>", page)

    def test_migration_copies_pings_to_online(self):
        con = stats.db()
        with con:
            con.execute("DROP TABLE recent")
            con.execute("""CREATE TABLE recent(slot TEXT, v TEXT, pings INTEGER DEFAULT 0,
                installs INTEGER DEFAULT 0, updates INTEGER DEFAULT 0, PRIMARY KEY(slot, v))""")
            con.execute("INSERT INTO recent(slot, v, pings) VALUES('2026-11-26T17:50','0.6.1',4)")
        con.close()
        stats.init()
        stats.init()  # повторный запуск не копирует второй раз
        con = stats.db()
        online = con.execute("SELECT online FROM recent").fetchone()[0]
        con.close()
        self.assertEqual(online, 4)


class Foreign(unittest.TestCase):
    """Чужие сборки («Light Browser» с 0.8.x) шлют отметки сюда — на панели они не в счёт."""

    NOW = stats.datetime(2026, 12, 9, 12, 5, tzinfo=stats.timezone.utc)
    RELEASES = {"0.6.2": "2026-11-27", "0.6.3": "2026-11-27", "0.7.1": "2026-12-07",
                "0.7.4": "2026-12-07"}

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.saved = stats.DB, stats.utcnow, os.environ.get("AXIOM_STATS_BETA")
        stats.DB = os.path.join(self.tmp.name, "foreign.db")
        os.environ["AXIOM_STATS_BETA"] = os.path.join(self.tmp.name, "beta")
        os.makedirs(os.environ["AXIOM_STATS_BETA"])
        stats.init()
        stats.save_releases(self.RELEASES)
        self.beta("0.7.5-beta.255")

    def tearDown(self):
        stats.DB, stats.utcnow, beta = self.saved
        if beta is None:
            os.environ.pop("AXIOM_STATS_BETA", None)
        else:
            os.environ["AXIOM_STATS_BETA"] = beta
        self.tmp.cleanup()

    def beta(self, version):
        """Бета, которую CI залил на сервер последней (файл VERSION: номер и коммит)."""
        with open(os.path.join(os.environ["AXIOM_STATS_BETA"], "VERSION"), "w", encoding="utf-8") as f:
            f.write(f"{version}\n717f05d8f88eb0090d6d5463ff6ac8338fb1d8ea\n")

    def ping(self, v, at=None, **flags):
        at = at or self.NOW
        stats.utcnow = lambda: at
        self.assertTrue(stats.record({"v": v, "os": "windows", **flags}))
        stats.utcnow = lambda: self.NOW

    def ours(self, v, day="2026-12-09"):
        con, ours = stats.panel_db()
        con.close()
        return ours(v, day)

    def test_light_browser_versions_leave_the_table_and_the_counters(self):
        new = {"d": True, "w": True, "m": True, "new": True, "vd": True, "o": True}
        self.ping("0.7.4", **new)
        nov30 = stats.datetime(2026, 11, 30, 19, 0, tzinfo=stats.timezone.utc)
        for v in ("0.8.0", "0.8.1", "0.8.2", "0.8.3", "0.8.4", "0.8.5", "0.8.7"):
            self.ping(v, at=nov30, up=True, vd=True)
        self.ping("0.8.7", **new, up=True, imo=True, bj=True, bd=True)
        page = stats.dashboard()
        for v in ("0.8.0", "0.8.5", "0.8.7"):
            self.assertNotIn(f"<tr><td>{v}</td>", page)
        self.assertIn("<tr><td>0.7.4</td><td>1</td><td>—</td></tr>", page)
        for tile in ('<div class="l">Сегодня</div><div class="n">1</div>',
                     '<div class="l">За неделю</div><div class="n">1</div>',
                     '<div class="l">За месяц</div><div class="n">1</div>',
                     '<div class="n">≈1</div>',
                     '<div class="l">Новые установки сегодня</div><div class="n">+1</div>',
                     "всего за всё время: 1",
                     '<div class="l">Обновились сегодня</div><div class="n">0</div>',
                     '<div class="l">Переехали за всё время</div><div class="n">0</div>',
                     '<div class="l">Бетатестеры</div><div class="n">0</div>'):
            self.assertIn(tile, page)
        self.assertIn('data-fmt="hour-tip" data-n="1"', page)
        self.assertNotIn('<span class="ver">0.8.7</span>', page, "в ленте их нет")
        self.assertIn("Не в счёт: 0.8.7, 0.8.5, 0.8.4, 0.8.3, 0.8.2, 0.8.1, 0.8.0.", page)

    def test_pings_before_our_release_are_foreign(self):
        # «0.7.1» чужой сборки пинговала с 30 ноября, наша 0.7.1 вышла 7 декабря.
        self.ping("0.7.1", at=stats.datetime(2026, 11, 30, 19, 0, tzinfo=stats.timezone.utc),
                  new=True, d=True, vd=True)
        self.ping("0.7.1", at=stats.datetime(2026, 12, 7, 20, 0, tzinfo=stats.timezone.utc),
                  up=True, d=True, vd=True)
        page = stats.dashboard()
        self.assertIn("<tr><td>0.7.1</td><td>0</td><td>1</td></tr>", page)
        self.assertIn("всего за всё время: 0", page)
        self.assertIn("Не в счёт: 0.7.1 до 7 декабря.", page)

    def test_the_release_in_beta_counts_at_once(self):
        # 0.7.5 вышла, а сервер ещё не спросил GitHub: на сервере бета 0.7.5-beta.255.
        self.ping("0.7.5", up=True, d=True, vd=True)
        self.assertIn("<tr><td>0.7.5</td><td>1</td><td>1</td></tr>", stats.dashboard())
        cases = {"0.7.5": 1, "0.7.5-beta.255": 1, "0.7.5-beta.247": 1, "0.7.5-beta.256": 0,
                 "0.7.4-beta.239": 1, "0.6.3-beta.208": 1, "0.7.6": 0, "0.8.0-beta.5": 0,
                 "0.7.0": 1, "0.6.3": 1, "0.7.7": 0}
        for v, want in cases.items():
            self.assertEqual(self.ours(v), want, v)
        # Выпуск на GitHub: его день — с него и в счёт, бета на сервере тут ни при чём.
        stats.save_releases({"0.7.5": "2026-12-09"})
        self.assertEqual(self.ours("0.7.5", "2026-12-08"), 0)
        self.assertEqual(self.ours("0.7.5"), 1)
        # Бета ушла дальше: следующий выпуск — 0.7.6.
        self.beta("0.7.6-beta.270")
        self.assertEqual(self.ours("0.7.6"), 1)
        self.assertEqual(self.ours("0.7.5-beta.260"), 1)
        # Беты на сервере нет: в счёт — выпуски и беты от них, без предела номера.
        os.remove(os.path.join(os.environ["AXIOM_STATS_BETA"], "VERSION"))
        self.assertEqual(self.ours("0.7.6"), 0)
        self.assertEqual(self.ours("0.7.5-beta.999"), 1)

    def test_withdrawn_0_7_0_still_counts_as_0_6_2(self):
        self.ping("0.7.0", up=True, d=True, vd=True)
        page = stats.dashboard()
        self.assertIn("<tr><td>0.6.2</td><td>1</td><td>1</td></tr>", page)
        self.assertNotIn("Не в счёт", page)

    def test_until_github_answers_everything_counts(self):
        con = stats.db()
        with con:
            con.execute("DELETE FROM releases")
        con.close()
        self.ping("0.8.7", up=True, d=True, vd=True)
        page = stats.dashboard()
        self.assertIn("<tr><td>0.8.7</td><td>1</td><td>1</td></tr>", page)
        self.assertNotIn("Не в счёт", page)

    def test_releases_come_from_github_and_are_never_forgotten(self):
        got = stats.release_days([
            {"tag_name": "v0.7.4", "published_at": "2026-12-07T15:41:06Z", "prerelease": False},
            {"tag_name": "beta", "published_at": "2026-11-26T11:09:28Z", "prerelease": True},
            {"tag_name": "v0.9.0", "published_at": None, "draft": True},
            {"tag_name": "v0.7.9", "published_at": "2026-12-10T00:00:00Z", "draft": True},
            {"tag_name": "v1.0", "published_at": "2026-12-07T00:00:00Z"},
            {"tag_name": "v0.7.3x", "published_at": "2026-12-07T00:00:00Z"},
            {"tag_name": "v0.6.3", "published_at": "вчера"},
            {"tag_name": 7, "published_at": "2026-12-07T00:00:00Z"},
            "мусор",
        ])
        self.assertEqual(got, {"0.7.4": "2026-12-07"})
        stats.save_releases({"0.6.3": "2026-11-29", "0.7.2": "2026-12-07"})
        stats.save_releases({})
        con = stats.db()
        known = dict(con.execute("SELECT v, day FROM releases"))
        con.close()
        self.assertEqual(known["0.6.3"], "2026-11-27", "день выхода — самый ранний")
        self.assertEqual(known["0.7.2"], "2026-12-07")
        self.assertIn("0.7.1", known, "выпуск, которого уже нет на GitHub, не забыт")


class Connections(unittest.TestCase):
    """Предел одновременных соединений и тихий обрыв клиентом."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        stats.DB = os.path.join(self.tmp.name, "test.db")
        stats.init()
        stats.LIMITERS = {p: stats.Limiter(*lim) for p, lim in stats.LIMITS.items()}
        self.srv = stats.Server(("127.0.0.1", 0), stats.Handler, limit=2)
        self.port = self.srv.server_address[1]
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()

    def tearDown(self):
        self.srv.shutdown()
        self.srv.server_close()
        self.tmp.cleanup()

    def health(self):
        con = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            con.request("GET", "/health")
            return con.getresponse().status
        except (ConnectionError, http.client.HTTPException, OSError):
            return None
        finally:
            con.close()

    def slow(self):
        """Клиент прислал заголовки с Content-Length и молчит."""
        s = socket.create_connection(("127.0.0.1", self.port), timeout=5)
        s.sendall(b"POST /p HTTP/1.1\r\nHost: x\r\nContent-Length: 100\r\n\r\n")
        return s

    def test_slow_clients_do_not_pile_up_threads(self):
        held = [self.slow(), self.slow()]
        time.sleep(0.3)
        # Оба места заняты: третье соединение закрывают, сервер не плодит потоки.
        self.assertIsNone(self.health())
        for s in held:
            s.close()
        # Места освободились — сервер отвечает как прежде.
        for _ in range(50):
            if self.health() == 200:
                break
            time.sleep(0.05)
        self.assertEqual(self.health(), 200)

    def test_client_that_hangs_up_leaves_no_traceback(self):
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            for _ in range(5):
                # Тело не дослано, соединение оборвано (SO_LINGER с нулём шлёт RST):
                # ответ сервера упирается в закрытый сокет.
                s = self.slow()
                s.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER,
                             struct.pack("HH" if os.name == "nt" else "ii", 1, 0))
                s.close()
            time.sleep(0.5)
            self.assertEqual(self.health(), 200)
        self.assertNotIn("Traceback", err.getvalue())


if __name__ == "__main__":
    unittest.main()
