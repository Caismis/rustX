import {registerHooks} from 'node:module';
const ids = [], suite = [];
export function it(name) { ids.push([...suite,name].join(' / ')); }
export function describe(name, register) { suite.push(name); register(); suite.pop(); }
registerHooks({resolve(specifier, context, next) {
  if (specifier === 'node:test') return {shortCircuit:true, url:'data:text/javascript,export const it=globalThis.collectIt,describe=globalThis.collectSuite'};
  return next(specifier,context);
}});
Object.assign(globalThis,{collectIt:it,collectSuite:describe});
await import(`${process.cwd()}/test/${process.argv[2]}.test.ts`);
console.log(JSON.stringify(ids));
