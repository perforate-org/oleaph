import { defineCollection } from 'astro:content';
import { docsSchema } from '@astrojs/starlight/schema';
import { docs } from './docs';

export const collections = { docs: defineCollection({ loader: docs(), schema: docsSchema() }) };
