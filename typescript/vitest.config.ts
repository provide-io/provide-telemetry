// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

import { defineConfig } from 'vitest/config';

export default defineConfig({
  // Legacy (experimentalDecorators) lowering, stated here because Vite >= 8.1
  // only applies a tsconfig's compilerOptions to files its `include` matches.
  // tsconfig.json includes src/ alone, so decorators written in tests/ were
  // lowered as TC39 standard decorators and traceDecorator — a legacy method
  // decorator — received no descriptor. This is what pinned vite to ~8.0.
  oxc: { decorator: { legacy: true } },
  test: {
    globals: true,
    environment: 'happy-dom',
    exclude: ['**/node_modules/**', '**/dist/**', '**/.stryker-tmp/**'],
    coverage: {
      provider: 'v8',
      reporter: ['text', 'json', 'html'],
      include: ['src/**/*.ts'],
      exclude: ['src/index.ts', 'src/otel-noop.ts', '**/.stryker-tmp/**'],
      thresholds: {
        lines: 100,
        functions: 100,
        branches: 100,
        statements: 100,
      },
    },
  },
});
