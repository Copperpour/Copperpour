import { glob, readFile } from 'node:fs/promises';
import sharp from 'sharp';
import { optimize } from 'svgo';
import { defineConfig } from 'vite';

const optimizeSvg = (path, source) =>
  optimize(source, {
    path,
    multipass: true, // joins the thousands of short strokes in the sheets
    // In mm. These two are only drawn small, so 0.01 mm is enough; the other drawings need 0.001 mm.
    floatPrecision: /ground-plane|back-copper/.test(path) ? 2 : 3,
    plugins: [{
      name: 'preset-default',
      params: {
        overrides: {
          removeComments: { preservePatterns: [/CERN-OHL/] },
          // The page picks a drawing's colors and parts with #id. SVGO cannot see that and would remove them.
          inlineStyles: false,
          cleanupIds: false,
          removeEmptyContainers: false,
          removeHiddenElems: false,
        },
      },
    }],
  }).data;

const images = {
  name: 'site-images',
  apply: 'build',
  // Files that other sites or license terms need, but that no tag on the page loads.
  async buildStart() {
    for await (const fileName of glob(['social-card.png', '{fonts,img}/*.txt'], { cwd: import.meta.dirname })) {
      this.emitFile({ type: 'asset', fileName, source: await readFile(new URL(fileName, import.meta.url)) });
    }
  },
  async generateBundle(_, bundle) {
    for (const file of Object.values(bundle)) {
      if (file.fileName.endsWith('.svg')) file.source = optimizeSvg(file.fileName, String(file.source));
      if (file.fileName.endsWith('.png')) file.source = await sharp(file.source).png({ compressionLevel: 9 }).toBuffer();
    }
  },
};

export default defineConfig({
  base: './',
  publicDir: false,
  build: {
    assetsInlineLimit: 0,
    // Keep the source paths: link previews and NOTICE.txt name them, and GitHub Pages caches for 10 minutes only.
    rolldownOptions: { output: { assetFileNames: ({ originalFileNames }) => originalFileNames[0] } },
  },
  plugins: [images],
});
