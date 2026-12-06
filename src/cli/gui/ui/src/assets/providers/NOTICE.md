# Provider icons

Monochrome marks (plus `../brand/alphacode.svg`, the full-colour application icon used for Alphacode's own providers) from `@lobehub/icons-static-svg` (MIT, https://github.com/lobehub/lobe-icons),
vendored so the GUI never loads them from a CDN (the app's CSP only allows `'self'` and `data:` images,
and the app should work offline).

The marks themselves are trademarks of their respective owners and are used only to identify the
provider. To add one: download it from the package, remove `<title>`, `style`, `width`, `height` and
`fill="currentColor"` (they are drawn as a CSS mask and take the text colour), and add the provider id
to `src/utils/providerIcons.ts`.
