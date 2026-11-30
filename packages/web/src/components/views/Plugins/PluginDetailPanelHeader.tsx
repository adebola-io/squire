import { Cell } from "retend";
import { SearchInput } from "squire-ui";

import classes from "./Plugins.module.css";

interface PluginDetailPanelHeaderProps {
  search: Cell<string>;
  onSearchChange: (value: string) => void;
  placeholder: string;
}

export function PluginDetailPanelHeader(props: PluginDetailPanelHeaderProps) {
  const { search, onSearchChange, placeholder } = props;
  const model = Cell.source(search.peek());
  model.listen(onSearchChange);
  search.listen((value) => {
    if (model.peek() !== value) model.set(value);
  });
  return (
    <div class={classes.detailPanelHeader}>
      <SearchInput model={model} placeholder={placeholder} label={placeholder} />
    </div>
  );
}
