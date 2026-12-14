import React from 'react';
import {Composition} from 'remotion';
import {Edit, EditProps} from './Edit';

const defaults: EditProps = {pieces: [], chunks: [], hook: '', cta: '', total: 10};

export const Root: React.FC = () => (
  <Composition
    id="Edit"
    component={Edit}
    width={1080}
    height={1920}
    fps={30}
    durationInFrames={300}
    defaultProps={defaults}
    calculateMetadata={({props}) => ({durationInFrames: Math.round((props.total + 2) * 30)})}
  />
);
