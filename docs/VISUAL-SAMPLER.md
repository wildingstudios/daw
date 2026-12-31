# Visual Sampler and Video FX

Use a MIDI note to show an image or play a silent video in **View > Panels > Video**. The picture lasts for the held note. When the last note ends, the Video panel returns to the picture at the current timeline position. You can also process the pictures on an ordinary track without a sampler.

For a separate picture beside the sampler, choose **View > Panels in windows > Video**. The default shortcut for the Video panel is **Ctrl+Shift+V** on Windows and Linux or **⌘+Shift+V** on macOS.

![Visual Sampler with D4 playing the second picture in Waves](images/visual-sampler.png)

## Assign media to notes

1. Open a track's **FX**, choose **+ Add** and search for **Visual Sampler**. You can also use **Track > FX > Add instrument > Visual Sampler**.
2. Drag an image or video from the media browser or file manager onto a piano key or its note row. The highlighted note gets a group named after the first file. Drop several files together to create one round robin group. On a fresh sampler, dropping onto C4 (MIDI 60) fills the empty starter group.
3. Drag a group from the canvas onto another note to share the group across keys. You can also select a group and click **+** beside a note or **−** to unassign it. Reassigning a note keeps the previous group's media and other notes intact. Undo restores the previous mapping in one step. To add files to an existing group, drop them on its card or choose **+ Media**.
4. To learn a note from hardware, arm the track, choose its MIDI input, click **MIDI learn** and play the note. Repeat to add more notes. Assigning a note to another group moves it there.
5. Drag groups to arrange the canvas. Drag the background to pan. Click empty space or choose **None** in the group menu to clear the selection and cancel MIDI learn. Your assignments and effects stay in place. Click a group name in **Media** to rename it. Click the chevron beside the tabs to collapse the inspector. Click a tab to reopen it. The keyboard stays visible while the inspector scrolls.

Hold a piano key to audition it. Each assigned note shows the group name and colour. Click the name to select that group on the canvas. Scroll over the piano or note names with the mouse wheel or trackpad. Hover over the keyboard and drag the scrollbar to move through all 128 pitches, or use the octave buttons.

During playback, each note in a MIDI item on the sampler track lights up its key, even with the Video panel closed. Assigned groups light up too. The **Media** list highlights the file currently playing in the selected group. If a key lights up with no picture, check that the note has a group and that its media files are available. A note on an unassigned key leaves the underlying picture alone.

A single file plays on every trigger. With several files, **Round robin** follows the list and starts again at the top. Use the arrows to change the order. **Shuffle** avoids immediate repeats and **Random** allows them. Notes share the sequence until you enable **Per note**. Use **+ Group** to give another note its own media and sequence.

Videos restart at the beginning on each trigger and loop while held. Within a sampler the most recent held note takes priority. Release it to reveal a previous note that is still held. Live input can trigger pictures while transport is stopped. For repeatable playback and export, record or draw notes on the sampler track. Playback and rendering count prior triggers when starting partway through the project.

The sampler follows the [project’s video track order](reference/project-settings.md#video). By default an image on a higher track covers the sampler. A picture on a lower track shows through transparent areas or when the note ends. On the sampler track itself, a held note appears over ordinary items. To reverse the order between tracks, open **Project Settings > Video > Which pictures show**.

## Apply video effects

Edit video effects directly in Visual Sampler. Click **FX** beside an assigned note for that pitch, or the FX button on a group card for all its pitches. Either button opens the inspector, even when collapsed. Choose **Sampler FX** to process every group together.

![Colour grade and vignette on the sampler output](images/visual-sampler-fx.png)

In the sampler, choose where the effects run. The stages run in this order.

| Stage | Applies to |
| --- | --- |
| **Group / note FX** with **Entire group** | All notes that trigger the selected group |
| **Group / note FX** with a note selected | That note only |
| **Sampler FX** | The sampler's picture while a note plays |
| **Track FX** | Pictures from this track, including ordinary items |

Choose **+ Add effect**. Use the arrows to reorder effects, **On** to bypass an effect, **Mix** to blend it with its input and **×** to remove it. Opacity reveals the picture underneath. Video effects run in chain order. Audio cables and pins control sound.

Drag a parameter up or down and double click to reset it. Click **A** beside a parameter, including On or Mix, to enable and show its [automation lane](AUTOMATION.md). Click it again to hide the lane and use the manual value. Turning automation back on restores the saved points. The **A** on the track header only changes lane visibility. Lanes follow the effect when it moves. The Video panel and [video render](RENDER.md#video-rendering) use the same automation.

The effects include crop, pan and zoom, opacity, rotate, mirror, kaleidoscope, colour grade, colour balance, hue shift, saturation, contrast, brightness, monochrome, invert, sepia, posterise, threshold, blur, glow, vignette, RGB split, pixelate, scanlines, film grain and wave warp.

For an ordinary video or image track, insert **Video FX** from **+ Add** in its FX chain. Both editors use the same effects. These devices are built into the DAW and stay out of the CLAP and VST3 packages.

![Track Video FX with crop, pan and zoom, colour grade and vignette](images/video-fx.png)

## Automation tools

With MCP, use `add_effect` with the track ID and kind `Visual Sampler` or `Video FX`. Pass the track ID and the returned FX ID to `video_rack` as `track` and `fx`. Read the rack, effect catalogue and automation targets, then supply the edited `rack` to apply it in one undo step. Keep existing IDs and allocate new ones from `next_id`, increasing it after each addition.

To switch a returned target on or off, send `video_rack` the same `track` and `fx` and an `automation` object with the target’s `param` ID and an `enabled` boolean. Omit `rack` on that call.
