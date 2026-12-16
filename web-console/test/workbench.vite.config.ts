import { defaultClientConditions } from 'vite';
import config from '../vite.config.ts';
import { workbenchFixture } from './e2e/workbench-host.ts';
export default {
  ...config,
  cacheDir: `${config.cacheDir}-workbench`,
  resolve: { ...config.resolve, conditions: defaultClientConditions.map(condition => condition === 'development|production' ? 'production' : condition) },
  optimizeDeps: {
    ...config.optimizeDeps,
    entries: ['index.html', 'test/fixtures/*.html', 'src/presentation/primitives/JsonCodeView.tsx'],
  },
  plugins: [workbenchFixture(), ...(config.plugins ?? [])],
};
