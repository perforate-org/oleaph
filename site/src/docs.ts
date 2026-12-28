// Reads the pages of `docs/`, which are written to be read on GitHub, as the
// pages of this site.
import { readdir, readFile, stat } from 'node:fs/promises';
import { dirname, join, relative, resolve } from 'node:path';
import type { Loader } from 'astro/loaders';

const REPOSITORY = 'https://github.com/perforate-org/oleaph';
/** The root of the repository. Astro runs in `site/`. */
const ROOT = resolve('..');
const DOCS = join(ROOT, 'docs');

/** The id of the page that `file`, below `docs/`, becomes. */
function pageId(file: string): string {
  return file === 'README.md' ? 'index' : file.replace(/\.md$/, '');
}

/** Where `target`, a link in `file` of `docs/`, leads from the site. */
async function resolved(file: string, target: string): Promise<string> {
  if (/^([a-z]+:|#)/.test(target)) return target;
  const [path = '', hash] = target.split('#');
  const place = resolve(DOCS, dirname(file), path);
  const anchor = hash ? `#${hash}` : '';
  const inDocs = relative(DOCS, place);
  if (!inDocs.startsWith('..') && inDocs.endsWith('.md')) {
    const id = pageId(inDocs);
    return id === 'index' ? `/${anchor}` : `/${id}/${anchor}`;
  }
  const kind = (await stat(place)).isDirectory() ? 'tree' : 'blob';
  return `${REPOSITORY}/${kind}/main/${relative(ROOT, place)}${anchor}`;
}

/** `text` of `file` with its links leading to pages of the site, or to GitHub. */
async function relinked(file: string, text: string): Promise<string> {
  // Blocks and spans of code are matched first, to be left as they are.
  const parts = text.split(/(^```[\s\S]*?^```|(?<!`)`[^`\n]+`(?!\())/m);
  const done = parts.map(async (part, nth) => {
    if (nth % 2 === 1) return part;
    let out = '';
    let end = 0;
    for (const link of part.matchAll(/\]\(([^)\s]+)\)/g)) {
      out += `${part.slice(end, link.index)}](${await resolved(file, link[1] ?? '')})`;
      end = link.index + link[0].length;
    }
    return out + part.slice(end);
  });
  return (await Promise.all(done)).join('');
}

/** The title of a page, its first paragraph as plain text, and what is below the title. */
function split(file: string, text: string): { title: string; description: string; body: string } {
  const [, title, body = ''] = /^# (.+)\n([\s\S]*)$/.exec(text) ?? [];
  if (!title) throw new Error(`docs/${file} does not begin with its title`);
  const first = body.trim().split('\n\n')[0] ?? '';
  const plain = first.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/[`*_]/g, '');
  return { title, description: plain.replace(/\s+/g, ' '), body };
}

/** Marks the cells that say whether something works, and the options, which must not break at `--`. */
function marked(html: string): string {
  return html
    .replace(/<td>(yes|no)<\/td>/g, '<td><span class="works-$1">$1</span></td>')
    .replace(/<code>(--[\w-]{1,24})<\/code>/g, '<code class="option">$1</code>');
}

/** Loads the pages of `docs/`. */
export function docs(): Loader {
  return {
    name: 'oleaph-docs',
    async load({ store, parseData, renderMarkdown, generateDigest, watcher }) {
      const load = async (file: string): Promise<void> => {
        const text = await readFile(join(DOCS, file), 'utf8');
        const { title, description, body: written } = split(file, text);
        const id = pageId(file);
        const editUrl = `${REPOSITORY}/edit/main/docs/${file}`;
        const data = await parseData({ id, data: { title, description, editUrl } });
        const body = await relinked(file, written);
        const rendered = await renderMarkdown(body);
        rendered.html = marked(rendered.html);
        store.set({ id, data, body, rendered, digest: generateDigest(text) });
      };
      const files = await readdir(DOCS, { recursive: true });
      store.clear();
      await Promise.all(files.filter((file) => file.endsWith('.md')).map(load));
      watcher?.add(DOCS);
      watcher?.on('change', (path) => {
        const file = relative(DOCS, path);
        if (!file.startsWith('..') && file.endsWith('.md')) void load(file);
      });
    },
  };
}

type Item = { label: string; link: string };

/** The sidebar: the tables of `docs/README.md`, a group for each heading. */
export async function sidebar(): Promise<{ label: string; items: Item[] }[]> {
  const text = await readFile(join(DOCS, 'README.md'), 'utf8');
  const sections = text.split(/^## /m).slice(1);
  const groups = sections.map(async (section) => {
    const label = section.slice(0, section.indexOf('\n'));
    const rows = [...section.matchAll(/^\| \[([^\]]+)\]\(([^)]+)\)/gm)];
    const items = rows.map(async ([, name = '', target = '']) => ({
      label: name,
      link: await resolved('README.md', target),
    }));
    return { label, items: await Promise.all(items) };
  });
  return Promise.all(groups);
}
