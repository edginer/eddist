export const processPostName = (name: string) => {
  // </b>(Lv1 xxxx-xxxx)<b> to <b>Lv1 xxxx-xxxx</b>
  const regex = /<\/b>(.*?)<b>/g;
  const parts = name.split(regex);
  const processedParts = parts.map((part, index) => {
    if (index % 2 === 0) {
      return part;
    } else {
      return (
        // biome-ignore lint/suspicious/noArrayIndexKey: text segments from regex split have no stable IDs
        <span key={index} className="text-cyan-700 dark:text-cyan-400">
          {part}
        </span>
      );
    }
  });
  return processedParts;
};
