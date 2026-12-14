import React from 'react';
import { HorizonSun } from './HorizonSun';

// The landscape stretches with the window. The switch keeps its aspect ratio
// and shares the same waterline and focal point in both dashboard layouts.
export const HorizonScene = React.memo(function HorizonScene(props: React.ComponentProps<typeof HorizonSun>) {
  return <div className="horizon-scene" data-on={props.on}>
    <div className="horizon-sky"/>
    <svg className="horizon-mountains" aria-hidden="true" viewBox="0 0 800 155" preserveAspectRatio="none">
      <g fill="rgb(var(--sun-1))" opacity=".68">
        {[[286,24],[357,64],[382,16],[429,48],[468,78],[498,32],[526,59],[542,15],[641,18],[683,41],[721,72],[758,31],[782,49]].map(([x,y], i) =>
          <circle key={x} cx={x} cy={y} r={i % 3 ? .72 : 1.15}/>) }
        <path d="M456 21l1 3 3 1-3 1-1 3-1-3-3-1 3-1zM704 21l.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8z"/>
      </g>
      <path d="M0 116 50 109 90 122 140 115 170 128 230 116 279 130 304 124 326 126 357 115 377 118 407 107 422 109 450 95 472 108 481 106 504 119 514 117 567 149 625 155H0Z M659 155 679 137 693 133 708 123 724 124 755 101 764 103 800 82V155Z" fill="rgb(var(--sun-2) / .23)"/>
      <path d="M0 110 38 118 56 114 96 127 118 126 145 135 201 121 239 133 279 128 319 138 346 132 370 135 400 126 425 131 445 126 465 130 488 122 522 143 558 155H0Z M682 155 700 145 726 140 755 121 769 124 800 108V155Z" fill="rgb(var(--sky))"/>
      <path d="M0 128 45 133 76 130 96 135 140 140 169 138 213 144 252 138 277 141 313 139 362 146 388 141 400 144 416 139 459 149 480 147 514 155H0Z M706 155 742 143 759 142 800 128V155Z" fill="rgb(var(--c-cardin))"/>
    </svg>
    <div className="horizon-water"/>
    <div className="horizon-control">
      <HorizonSun {...props} disabled={props.busy}/>
      {!props.on && <span aria-hidden="true">{props.label}</span>}
    </div>
  </div>;
});
