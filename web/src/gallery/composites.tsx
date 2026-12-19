import { Cell, Grid, Section, Sheet } from "./sheet";

export function Composites() {
  return (
    <Sheet id="composites" eyebrow="src/features/*"
      intro="Feature components built from the primitives and tokens on the other sheets. Examples come from the feature implementation as it lands."
    >
      <Section title="Feature samples" note="No feature composites are available in M0.">
        <Grid columns={3}>
          <Cell title="MergeBox" note="features/pull/merge-box.tsx">Pull requests · M2</Cell>
          <Cell title="QueueBatch" note="features/queue/batch.tsx">Merge queue · M4</Cell>
          <Cell title="SessionEvent" note="features/session/event.tsx">Agent sessions · M6</Cell>
          <Cell title="PermissionRequest" note="features/session/permission.tsx">Agent sessions · M6</Cell>
          <Cell title="StackNav" note="features/pull/stack-nav.tsx">Stacked pull requests · M7</Cell>
          <Cell title="PropertiesRail" note="features/properties/">Issue planning · M5</Cell>
          <Cell title="Composer" note="features/comment/composer.tsx">Pull request review · M2</Cell>
        </Grid>
      </Section>
    </Sheet>
  );
}
