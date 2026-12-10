export const numericCharRefPattern = "&#(?:[xX]([0-9a-fA-F]+)|([0-9]+));";

// The server stores non-ASCII and out-of-range refs as typed, so fromCodePoint could throw on them.
export const decodeNumericCharRef = (ref: string, hexDigits?: string, decDigits?: string) => {
  const code = hexDigits ? Number.parseInt(hexDigits, 16) : Number.parseInt(decDigits ?? "", 10);
  return code <= 0x10ffff && (code < 0xd800 || code > 0xdfff) ? String.fromCodePoint(code) : ref;
};

export const decodeNumericCharRefs = (str: string) =>
  str.replace(new RegExp(numericCharRefPattern, "g"), decodeNumericCharRef);
