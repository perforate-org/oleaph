// An Express app that the tests of oleaph-wasm call, written as for Node:
// `listen` names the handler Oleaph calls. Built to tests/js-node.wasm by
// build.sh.

import { mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import express from "express";
import native from "./native.cjs";
import { db, defineMap, procedures, t } from "@oleaph/app";
import { warm } from "@oleaph/app/node";

/** The count, under the key `count` of the app's space. */
const counts = defineMap("counts", t.text, t.i64);

/** What a file says while the app is built, whose space no call is there to read. */
const built = readFileSync("public/hello.txt", "utf8");

const app = express();
app.use(express.json());
app.use("/static", express.static("public"));
app.get("/files", (req, res) => {
  res.type("text").send(readFileSync("public/hello.txt", "utf8"));
});
app.get("/built", (req, res) => {
  res.type("text").send(built);
});
app.get("/", (req, res) => {
  res.send("hello from express");
});
app.get("/users/:id", (req, res) => {
  res.json({ id: req.params.id, q: req.query.q ?? null });
});
app.post("/echo", (req, res) => {
  res.status(201).json({ got: req.body });
});
app.get("/count", (req, res) => {
  res.type("text").send(String(db.get(counts, "count") ?? 0n));
});
app.post("/count", (req, res) => {
  res.type("text").send(String(db.add(counts, "count", 1n)));
});
app.post("/notes/:name", (req, res) => {
  mkdirSync("notes", { recursive: true });
  writeFileSync(`notes/${req.params.name}.txt`, req.body.text);
  res.status(201).end();
});
app.get("/notes", (req, res) => {
  res.json(readdirSync("notes").map((name) => [name, readFileSync(`notes/${name}`, "utf8")]));
});
app.get("/notes/:name/again", (req, res) => {
  writeFileSync(`notes/${req.params.name}.txt`, "again");
  res.end();
});
app.get("/native", (req, res) => {
  res.type("text").send(String(native));
});
app.get("/nothing", (req, res) => {
  res.status(204).end();
});
app.get("/away", (req, res) => {
  res.cookie("seen", "yes").redirect("/");
});
app.use((error: Error, req: express.Request, res: express.Response, next: express.NextFunction) => {
  res.status(500).type("text").send(`failed: ${error.message}`);
});

app.listen(3000);
warm(["/"]);
export { incomingHandler } from "@oleaph/app/node";

// No procedures: only the handler.
export const { call, catalog } = procedures({});
