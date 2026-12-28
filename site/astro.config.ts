import starlight from '@astrojs/starlight';
import { defineConfig } from 'astro/config';
import linksValidator from 'starlight-links-validator';
import { sidebar } from './src/docs';

export default defineConfig({
  integrations: [
    starlight({
      title: 'Oleaph',
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/perforate-org/oleaph' }],
      sidebar: await sidebar(),
      customCss: ['./src/styles/site.css'],
      expressiveCode: { shiki: { langAlias: { gql: 'cypher' } } },
      plugins: [linksValidator()],
    }),
  ],
});
