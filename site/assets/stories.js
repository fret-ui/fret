import {readAsset} from './player.js';

const gallery = new URL('../demos/gallery/', import.meta.url);
export const storyManifest = () => readAsset(new URL('manifest.json', gallery), 'json');
export const storyFile = (path) => readAsset(new URL(path, gallery));

// The player compiles one module without a package filesystem. Expand only
// this story's literal Fluent calls. Padding keeps diagnostic byte offsets stable.
export function playable(source, messages) {
  return source.replace(/\/\/[^\n]*|"(?:\\.|[^"\\])*"|\bt\("(trip-[a-z-]+)"\)/g, (token, id) => {
    if (!id || !Object.hasOwn(messages, id)) return token;
    return JSON.stringify(messages[id]).padEnd(token.length);
  });
}
