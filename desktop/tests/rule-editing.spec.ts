import {test,expect,type Page} from '@playwright/test';

test.beforeEach(async({page})=>{
 await page.goto('/');
 await page.getByRole('button',{name:'Quy tắc',exact:true}).click();
});

test('cancel editing clears the editor and adds the next rule without replacing the original',async({page})=>{
 await page.getByRole('button',{name:'*.example.org',exact:true}).click();
 await page.locator('#rule-pattern').fill('bad host');
 await page.getByRole('button',{name:'Cập nhật',exact:true}).click();
 await expect(page.locator('.field-error')).toContainText('không có khoảng trắng');
 await page.getByRole('button',{name:'Hủy sửa',exact:true}).click();
 await expect(page.locator('#rule-pattern')).toHaveValue('');
 await expect(page.locator('#rule-pattern')).toBeFocused();
 await expect(page.getByLabel('Thêm quy tắc',{exact:true})).toBeVisible();
 await expect(page.getByRole('button',{name:'Hủy sửa',exact:true})).toHaveCount(0);
 await expect(page.getByRole('button',{name:'Cập nhật',exact:true})).toHaveCount(0);
 await expect(page.locator('.field-error')).toHaveCount(0);
 await expect(page.locator('.rule-row.editing')).toHaveCount(0);
 await expect(page.getByText('Có thay đổi chưa áp dụng')).toHaveCount(0);
 await page.locator('#rule-pattern').fill('new.example.test');
 await page.getByRole('button',{name:'Thêm',exact:true}).click();
 await expect(page.locator('.rule-row')).toHaveCount(5);
 await expect(page.getByRole('button',{name:'*.example.org',exact:true})).toBeVisible();
 await expect(page.getByRole('button',{name:'new.example.test',exact:true})).toBeVisible();
 await expect(page.locator('.rule-row').filter({has:page.getByRole('button',{name:'new.example.test',exact:true})})).toContainText('USB');
});

test('cancel editing preserves other unsaved rules and fits a compact window',async({page})=>{
 await page.setViewportSize({width:960,height:680});
 await page.locator('#rule-pattern').fill('pending.example.test');
 await page.getByRole('button',{name:'Thêm',exact:true}).click();
 await page.getByRole('button',{name:'portal.example.test',exact:true}).click();
 await page.locator('#rule-pattern').fill('discarded.example.test');
 const cancel=page.getByRole('button',{name:'Hủy sửa',exact:true});
 await cancel.scrollIntoViewIfNeeded();
 await expect(cancel).toBeInViewport();
 await expect(page.getByRole('button',{name:'Cập nhật',exact:true})).toBeInViewport();
 expect(await page.locator('.rule-editor').evaluate(el=>el.scrollWidth<=el.clientWidth)).toBeTruthy();
 await cancel.click();
 await expect(page.getByText('Có thay đổi chưa áp dụng')).toBeVisible();
 await expect(page.getByRole('button',{name:'pending.example.test',exact:true})).toBeVisible();
 await expect(page.getByRole('button',{name:'portal.example.test',exact:true})).toBeVisible();
 await expect(page.getByRole('button',{name:'discarded.example.test',exact:true})).toHaveCount(0);
 await page.getByRole('button',{name:'Lưu thay đổi',exact:true}).click();
 await expect(page.getByText('Có thay đổi chưa áp dụng')).toHaveCount(0);
 await expect(page.locator('.rule-row')).toHaveCount(5);
});

test('invalid URL suggests its hostname and leaves the saved list intact',async({page})=>{
 const field=page.locator('#rule-pattern');
 await field.fill('https://example.test/path?source=demo');
 await page.getByRole('button',{name:'Thêm',exact:true}).click();
 await expect(page.locator('.field-error')).toContainText('Có thể nhập example.test.');
 await expect(page.locator('.rule-row')).toHaveCount(4);
 await field.fill('203.0.113.0/24');
 await page.getByRole('button',{name:'Thêm',exact:true}).click();
 await expect(page.getByRole('button',{name:'203.0.113.0/24',exact:true})).toBeVisible();
});

async function dragRule(page:Page,from:number,to:number){
 const rows=page.locator('.rule-row');
 const grip=rows.nth(from).locator('.rule-grip');
 await expect(grip).toBeVisible({timeout:2500});
 await grip.scrollIntoViewIfNeeded();
 const start=(await grip.boundingBox())!;
 const end=(await rows.nth(to).boundingBox())!;
 const x=start.x+start.width/2,y=start.y+start.height/2;
 await page.mouse.move(x,y);
 await page.mouse.down();
 await page.mouse.move(x,y+(to>from?8:-8),{steps:2});
 await page.mouse.move(x,end.y+end.height*(to>from?0.8:0.2),{steps:18});
 await page.mouse.up();
}

test('drag changes first-match priority and saves the chosen order',async({page},testInfo)=>{
 await page.emulateMedia({colorScheme:'dark'});
 const patterns=page.locator('.rule-pattern'),initial=await patterns.allTextContents();
 await page.screenshot({path:testInfo.outputPath('rule-order.png')});
 await page.locator('#rule-pattern').fill('*.test');
 await page.locator('#rule-route').click();
 await page.getByRole('option',{name:'Internet USB',exact:true}).click();
 await page.getByRole('button',{name:'Thêm',exact:true}).click();
 await page.getByRole('button',{name:'Lưu thay đổi',exact:true}).click();
 await page.getByRole('textbox',{name:'Hostname cần thử'}).fill('portal.example.test');
 const probe=page.getByRole('button',{name:'Kiểm tra quy tắc',exact:true});
 await probe.click();
 await expect(page.locator('.probe-result')).toContainText('Quy tắc #1');
 await dragRule(page,4,0);
 await expect(patterns).toHaveText(['*.test',...initial]);
 await expect(page.locator('.probe-result')).toHaveCount(0);
 await probe.click();
 await expect(page.locator('.probe-result')).toContainText('Internet USB');
 await page.getByRole('button',{name:'Lưu thay đổi',exact:true}).click();
 await dragRule(page,0,3);
 await expect(patterns).toHaveText([...initial.slice(0,3),'*.test',initial[3]]);
 await page.getByRole('button',{name:'Hủy thay đổi',exact:true}).click();
 await expect(patterns).toHaveText(['*.test',...initial]);
});

test('long list scrolls during a drag and keeps the current rule edit',async({page})=>{
 await page.setViewportSize({width:960,height:680});
 for(let i=0;i<8;i++){
  await page.locator('#rule-pattern').fill('extra-'+i+'.example.test');
  await page.getByRole('button',{name:'Thêm',exact:true}).click();
 }
 await page.getByRole('button',{name:'Lưu thay đổi',exact:true}).click();
 await page.getByRole('button',{name:'portal.example.test',exact:true}).click();
 await page.locator('#rule-pattern').fill('edited.example.test');
 const main=page.locator('main'),rows=page.locator('.rule-row');
 const grip=rows.first().locator('.rule-grip');
 await grip.scrollIntoViewIfNeeded();
 const start=(await grip.boundingBox())!,view=(await main.boundingBox())!;
 const x=start.x+start.width/2,y=start.y+start.height/2,bottom=view.y+view.height-4;
 const offset=await main.evaluate(el=>el.scrollTop);
 await page.mouse.move(x,y);await page.mouse.down();
 await page.mouse.move(x,y+10,{steps:2});await page.mouse.move(x,bottom,{steps:15});
 await expect.poll(()=>main.evaluate(el=>el.scrollTop),{timeout:4000}).toBeGreaterThan(offset+50);
 await page.mouse.move(x,bottom-35,{steps:5});await page.mouse.up();
 await expect(rows.first().locator('.rule-pattern')).toHaveText('192.0.2.20');
 await expect(page.locator('.rule-row.editing .rule-pattern')).toHaveText('portal.example.test');
 await expect(page.locator('#rule-pattern')).toHaveValue('edited.example.test');
});
