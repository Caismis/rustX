import type { SourceExposure, SourcePolicyDocument as Policy } from '../../../../../protocol/app-server/v103';

export function setExposure(policy: Policy, exposure: SourceExposure): Policy {
  const next = { ...policy, exposure };
  if (exposure === 'disabled' && (policy.exposure === 'code_mode' || policy.resume_code_mode)) {
    next.resume_code_mode = true;
  } else delete next.resume_code_mode;
  return next;
}

export function toggleSource(policy: Policy, enabled: boolean): Policy {
  return setExposure(policy, enabled ? policy.resume_code_mode || policy.exposure === 'code_mode' ? 'code_mode' : 'direct' : 'disabled');
}

export function selectTools(policy: Policy, selection: Policy['selection']): Policy {
  if ((selection === 'all') === (policy.selection === 'all')) return { ...policy, selection };
  return { ...policy, selection, resources: policy.resources ?? policy.selection === 'all' };
}
