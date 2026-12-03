import type { JsonTreeLabels } from '../../presentation/primitives/JsonTree';
import type { Translate } from '../../locale/translation';

export function jsonLabels(tx: Translate): JsonTreeLabels {
  return {
    copyValue: tx('trajectory:copy.copy-value'),
    copyJson: tx('trajectory:copy.copy-json'),
    copyPath: tx('trajectory:copy.copy-path'),
    copyPrettyJson: tx('trajectory:copy.copy-pretty-json'),
    copyCompactJson: tx('trajectory:copy.copy-compact-json'),
    copied: tx('trajectory:copied'),
    copyFailed: tx('trajectory:copy.copy-failed'),
    collapseNode: tx('trajectory:collapse'),
    expandNode: tx('trajectory:expand'),
    copyButtonTitle: action => action,
  };
}
