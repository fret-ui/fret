// Cargo runner for dependency-free wasm32-unknown-unknown libtest binaries.
// A panic traps in WebAssembly. A normal exit returns libtest's status.
const bytes = require('node:fs').readFileSync(process.argv[2]);
const suite = new WebAssembly.Instance(new WebAssembly.Module(bytes));
process.exitCode = suite.exports.main(0, 0);
