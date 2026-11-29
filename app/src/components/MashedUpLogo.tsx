import React from "react";

export interface MashedUpLogoProps extends React.SVGProps<SVGSVGElement> {
  title?: string;
}

/**
 * MashedUp geometric "MU" vector logo mark.
 * Pure filled analytical paths (lines + circular arcs), scales cleanly to any size.
 */
export const MashedUpLogo: React.FC<MashedUpLogoProps> = ({
  title,
  className,
  ...props
}) => (
  <svg
    xmlns="http://www.w3.org/2000/svg"
    viewBox="0 0 204 158"
    fill="currentColor"
    role={title ? "img" : undefined}
    aria-label={title}
    aria-hidden={title ? undefined : true}
    className={className}
    {...props}
  >
    {title ? <title>{title}</title> : null}
    <path d="M 13.665 153 A 102 102 0 0 1 0 102 L 0 56 A 56 56 0 0 1 102 24.063 A 56 56 0 0 1 204 56 L 204 102 A 102 102 0 0 1 190.335 153 A 10 10 0 0 1 173.014 143 A 82 82 0 0 0 184 102 L 184 56 A 36 36 0 0 0 112 56 L 112 100 A 10 10 0 0 1 92 100 L 92 56 A 36 36 0 0 0 20 56 L 20 102 A 82 82 0 0 0 30.986 143 A 10 10 0 0 1 13.665 153 Z" />
    <path d="M 46 58 A 10 10 0 0 1 66 58 L 66 102 A 36 36 0 0 0 138 102 L 138 58 A 10 10 0 0 1 158 58 L 158 102 A 56 56 0 0 1 46 102 Z" />
  </svg>
);
