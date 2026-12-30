import { useEffect, useRef } from 'react';
import { onTrayCommand } from '../bridge';
import { usePlayback } from './PlaybackProvider';

/** P1.2: routes native tray menu commands to the audio engine's frontend
 *  context — the queue semantics ("next" means the frontend's queue) live
 *  here, not in Rust. Renders nothing; subscribes once for its lifetime
 *  and always reads the LATEST actions through a ref so re-renders never
 *  stack subscriptions. */
export function TrayBridge(): null {
  const playback = usePlayback();
  const actionsRef = useRef(playback);
  actionsRef.current = playback;

  useEffect(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    onTrayCommand((command) => {
      if (command === 'play_pause') actionsRef.current.actions.togglePlay();
      else actionsRef.current.actions.next();
    })
      .then((unlisten) => {
        if (disposed) unlisten();
        else stop = unlisten;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      stop?.();
    };
  }, []);

  return null;
}
