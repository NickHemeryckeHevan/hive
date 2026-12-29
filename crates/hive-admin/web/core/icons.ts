import icons from './icons.json'

/** The SVG path of an icon, in a box of 24 by 24. */
export const iconPath = (name: string): string => (icons as Record<string, string>)[name] ?? ''
