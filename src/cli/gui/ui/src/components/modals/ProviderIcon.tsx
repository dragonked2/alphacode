import { providerBrandUrl, providerIconUrl } from '../../utils/providerIcons';

/** A provider's logo in a neutral tile, or its first letter when there is no logo for it. */
export function ProviderIcon({ id, name, active = false }: { id?: string | null; name?: string | null; active?: boolean }) {
  const brand = providerBrandUrl(id);
  if (brand) return <img className="ac-picon-brand" src={brand} alt="" aria-hidden="true" width={32} height={32} decoding="async" />;
  const url = providerIconUrl(id);
  const letter = (name || id || '?').replace(/^@/, '').trim().charAt(0).toUpperCase() || '?';
  return (
    <span className="ac-picon-tile" data-active={active || undefined} aria-hidden="true">
      {url ? <span className="ac-picon" style={{ ['--ac-picon' as string]: `url("${url}")` }} /> : <span className="ac-picon-letter">{letter}</span>}
    </span>
  );
}
