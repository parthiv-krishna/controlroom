<script lang="ts">
  // A request (permission, question, dialog, sandbox, contact, spawn) where it happened: answered
  // here while open (the attention line above the transcript points to it), then answered,
  // withdrawn or expired. A subagent's item is answered on the subagent.
  import RequestCard from '../../session/RequestCard.svelte';
  import { requestOf, type ItemOf } from '../../state/timeline.svelte';
  import { useTimeline } from '../context';

  let { item }: { item: ItemOf<'request'> } = $props();
  const ctx = useTimeline();
  const req = $derived(requestOf(item));
</script>

<RequestCard {req} s={ctx.s} />
