/**
 * Oleaph DB's client for Node.
 *
 * {@link defineMap} names a part of a space and the types of its keys and
 * values, made of {@link t}; {@link Space} reads and writes maps, each
 * operation in as few round trips as it allows. Keys and values lie as `oleaph-data` lays them out,
 * so what a Rust client or an app wrote reads the same here.
 *
 * `Space.graph` is the space's {@link Graph}: nodes, and edges
 * between them. {@link Space.gql} asks it queries.
 */

export {
  connect,
  type ConnectOptions,
  type GeneratedKey,
  generateKey,
  type KeyOptions,
  principalOf,
  publicKey,
} from "./client.ts";
export * from "./shared.ts";
