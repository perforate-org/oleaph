# The documentation as a site

The pages of [`docs/`](../docs/README.md) as a site with search, made with
[Starlight](https://starlight.astro.build). It is not published yet.

```sh
npm ci
npm run dev      # http://localhost:4321, and follows edits of docs/
npm run build    # into dist/, and fails on a link that leads nowhere
```

There is nothing to write here: a page added to `docs/` becomes a page of the site, and the tables of
`docs/README.md` are its sidebar.

`overrides` in `package.json` holds versions with security fixes that Starlight's dependencies do not
ask for yet (`svgo` 4.1.0). Drop them once they do.
