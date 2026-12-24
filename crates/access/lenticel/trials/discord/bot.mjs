// An ordinary bot that keeps its own data in Redis: nothing here knows Oleaph.
//
// Counts "trial <n>" of a webhook, answers with the count, every fifth time with a file, adds a
// reaction, and edits its answer. Each count is written at a different point of the work, so that a
// crash between any two of them would show.
import { AttachmentBuilder, Client, Events, GatewayIntentBits } from 'discord.js';
import Redis from 'ioredis';

const redis = new Redis(process.env.REDIS_URL);
redis.on('error', (error) => console.log('bot: redis', error.message));

const { Guilds, GuildMessages, MessageContent } = GatewayIntentBits;
const client = new Client({ intents: [Guilds, GuildMessages, MessageContent] });
client.once(Events.ClientReady, () => console.log('bot: ready'));
client.on(Events.Error, (error) => console.log('bot: error', error.message));
client.on(Events.MessageCreate, async (message) => {
  const number = message.webhookId && /^trial (\d+)$/.exec(message.content)?.[1];
  if (!number) return;
  const content = `answer ${number} ${await redis.incr('total')}`;
  const files = number % 5 === 0
    ? [new AttachmentBuilder(Buffer.from(`file ${number}`), { name: 'answer.txt' })]
    : [];
  const answer = await message.channel.send({ content, files });
  await redis.multi().hincrby('kinds', number % 3, 1).rpush('log', number).exec();
  await message.react('✅');
  await redis.eval("return redis.call('ZINCRBY', KEYS[1], 1, ARGV[1])", 1, 'board', `user${number % 4}`);
  await answer.edit(`${content} done`);
});

// `oleaph worker` puts the real token in.
client.login('placeholder');
