const icon = new URL('../../../../../../../assets/app-icons/alphacode.svg', import.meta.url).href;

export function BrandMark({ size = 24 }: { size?: number }) {
  return <img src={icon} width={size} height={size} alt="" className="shrink-0" draggable={false} />;
}
